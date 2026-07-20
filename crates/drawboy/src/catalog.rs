//! The models.dev provider catalog: the shared, always-fresh base directory of cloud models —
//! per-provider ids with display name, context window, input modalities, and release date.
//!
//! Two layers, same shape: an **embedded snapshot** (`models-dev.json`, trimmed by
//! `scripts/update-models-dev.js`) is the offline floor, and a **runtime refresh** from
//! `https://models.dev/api.json` keeps a long-running server current without a rebuild —
//! that runtime layer is what lets a model released yesterday resolve its real window today.
//! Refreshes are single-flight with a TTL; a failed fetch backs off and the last good data
//! (ultimately the snapshot) keeps serving — the catalog never goes empty because the network
//! did. Consumers: the resolution chain ([`crate::resolve_model`] — window cap + image gate)
//! and the settings page's model picker ([`crate::list_chat_models`] — metadata, chat-model
//! admission, and the keyless fallback listing).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::provider::ProviderKind;

static SNAPSHOT_RAW: &str = include_str!("models-dev.json");

const SOURCE_URL: &str = "https://models.dev/api.json";
/// How long a successful runtime fetch stays authoritative. models.dev syncs upstream hourly;
/// refreshing a few times a day keeps "released this week" models current without hammering it.
const FRESH_FOR: Duration = Duration::from_secs(3 * 60 * 60);
/// Back-off after a failed fetch, so an offline deployment stalls one request per minute at
/// worst, not every settings interaction.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// The full api.json is ~3MB; give slow links room.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// One catalog model, trimmed to what drawboy consumes.
#[derive(Debug, Clone)]
pub struct CatalogModel {
    /// The provider's real, callable model id (original casing).
    pub id: String,
    /// Human display name (`GPT-5.6 Sol`).
    pub name: String,
    /// `limit.context` — the model's context window, when the catalog knows it.
    pub context: Option<u32>,
    /// Whether `modalities.input` includes `image`.
    pub vision: bool,
    /// Whether this is a plain chat model: `modalities.output` is exactly `["text"]` — filters
    /// image/audio/realtime lines out of the picker wholesale. models.dev has no `mode` field
    /// and marks embeddings as text-output too (verified 2026-07-15), so those are excluded by
    /// name — the only text-output non-chat family in its data.
    pub chat: bool,
    /// Whether the model reasons (`reasoning: true`) — the gate for requesting reasoning output.
    pub reasoning: bool,
    /// The model's highest settable reasoning-effort level (`reasoning_options`'s `effort` values
    /// are ascending; this is the last), e.g. `max` for gpt-5.6, `high` for o3. `None` when the
    /// model exposes no effort levels (reasons at a fixed depth). See [`highest_effort`].
    pub reasoning_effort_max: Option<String>,
    /// `release_date` (`YYYY-MM-DD`), used to sort the picker newest-first.
    pub release_date: Option<String>,
}

/// Per-provider catalogs, keyed by models.dev provider id, then by **lowercased** model id.
type Catalog = HashMap<String, HashMap<String, CatalogModel>>;

struct CatalogState {
    catalog: Arc<Catalog>,
    /// Last successful runtime fetch; `None` means still on the embedded snapshot.
    refreshed_at: Option<Instant>,
    /// Last fetch attempt, success or not — the back-off clock.
    attempted_at: Option<Instant>,
}

static STATE: LazyLock<RwLock<CatalogState>> = LazyLock::new(|| {
    RwLock::new(CatalogState {
        catalog: Arc::new(parse_catalog(SNAPSHOT_RAW).unwrap_or_default()),
        refreshed_at: None,
        attempted_at: None,
    })
});

/// Single-flight guard: concurrent settings requests must not each download 3MB.
static REFRESH_GATE: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

// ---- the raw models.dev shape (runtime api.json and the trimmed snapshot both parse with it) --

#[derive(Deserialize)]
struct RawProvider {
    #[serde(default)]
    models: HashMap<String, RawModel>,
}

#[derive(Deserialize)]
struct RawModel {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    reasoning_options: Vec<RawReasoningOption>,
    #[serde(default)]
    limit: RawLimit,
    #[serde(default)]
    modalities: RawModalities,
}

#[derive(Deserialize)]
struct RawReasoningOption {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    values: Vec<String>,
}

#[derive(Default, Deserialize)]
struct RawLimit {
    #[serde(default)]
    context: Option<u64>,
}

#[derive(Default, Deserialize)]
struct RawModalities {
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    output: Vec<String>,
}

/// Parse a models.dev document, keeping only the providers declared in the profile table
/// (`catalog_id`) — the runtime api.json carries 160+ providers drawboy never asks about.
fn parse_catalog(raw: &str) -> Option<Catalog> {
    let parsed: HashMap<String, RawProvider> = serde_json::from_str(raw).ok()?;
    let wanted: Vec<&'static str> = ProviderKind::ALL
        .iter()
        .filter_map(|kind| kind.profile().catalog_id)
        .collect();

    let mut catalog = Catalog::new();
    for id in wanted {
        let Some(provider) = parsed.get(id) else {
            continue;
        };
        let models = provider
            .models
            .iter()
            .map(|(model_id, model)| {
                (
                    model_id.to_ascii_lowercase(),
                    CatalogModel {
                        id: model_id.clone(),
                        name: model.name.clone().unwrap_or_else(|| model_id.clone()),
                        context: model
                            .limit
                            .context
                            .filter(|context| *context > 0)
                            .map(|context| u32::try_from(context).unwrap_or(u32::MAX)),
                        vision: model.modalities.input.iter().any(|m| m == "image"),
                        chat: model.modalities.output == ["text"]
                            && !model_id.to_ascii_lowercase().contains("embedding"),
                        reasoning: model.reasoning,
                        reasoning_effort_max: model
                            .reasoning_options
                            .iter()
                            .find(|option| option.kind == "effort")
                            .and_then(|option| highest_effort(&option.values)),
                        release_date: model.release_date.clone(),
                    },
                )
            })
            .collect();
        catalog.insert(id.to_owned(), models);
    }
    (!catalog.is_empty()).then_some(catalog)
}

/// The reasoning-effort rank of a level name, ascending; unknown names sort below everything so
/// a future level drawboy does not recognize never masquerades as the highest.
pub(crate) fn effort_rank(level: &str) -> u8 {
    match level {
        "none" => 0,
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        _ => 0,
    }
}

/// The highest-ranked effort level in the list (models.dev lists them ascending, but rank so the
/// result is order-independent). `None` for an empty list.
fn highest_effort(values: &[String]) -> Option<String> {
    values
        .iter()
        .max_by_key(|level| effort_rank(level))
        .cloned()
}

/// Refresh the runtime layer if it is due (TTL expired, or still on the snapshot). Cheap no-op
/// when fresh; a failure keeps the current data and backs off. Call this at the top of the
/// settings endpoints (and anywhere else that wants day-fresh model data) — never required for
/// correctness, the embedded snapshot always serves.
pub async fn refresh_model_catalog() {
    if !refresh_due() {
        return;
    }
    let _flight = REFRESH_GATE.lock().await;
    // Re-check: the request we queued behind may have already refreshed.
    if !refresh_due() {
        return;
    }
    {
        let mut state = STATE.write().expect("catalog lock poisoned");
        state.attempted_at = Some(Instant::now());
    }

    match fetch_catalog().await {
        Ok(catalog) => {
            let mut state = STATE.write().expect("catalog lock poisoned");
            state.catalog = Arc::new(catalog);
            state.refreshed_at = Some(Instant::now());
        }
        Err(error) => {
            tracing::debug!(
                error,
                "models.dev refresh failed; serving the previous catalog"
            );
        }
    }
}

fn refresh_due() -> bool {
    let state = STATE.read().expect("catalog lock poisoned");
    if let Some(at) = state.refreshed_at
        && at.elapsed() < FRESH_FOR
    {
        return false;
    }
    if let Some(at) = state.attempted_at
        && at.elapsed() < RETRY_AFTER
    {
        return false;
    }
    true
}

async fn fetch_catalog() -> Result<Catalog, String> {
    let raw = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to initialize HTTP client: {error}"))?
        .get(SOURCE_URL)
        .send()
        .await
        .map_err(|error| format!("failed to reach models.dev: {error}"))?
        .error_for_status()
        .map_err(|error| format!("models.dev rejected the request: {error}"))?
        .text()
        .await
        .map_err(|error| format!("failed to read models.dev response: {error}"))?;
    parse_catalog(&raw).ok_or_else(|| "models.dev response did not parse as a catalog".to_owned())
}

fn snapshot(kind: ProviderKind) -> Option<(Arc<Catalog>, &'static str)> {
    let catalog_id = kind.profile().catalog_id?;
    let state = STATE.read().expect("catalog lock poisoned");
    Some((Arc::clone(&state.catalog), catalog_id))
}

/// Look one model up by id (case-insensitive) in the provider's catalog.
pub(crate) fn catalog_lookup(kind: ProviderKind, model_lc: &str) -> Option<CatalogModel> {
    let (catalog, catalog_id) = snapshot(kind)?;
    catalog.get(catalog_id)?.get(model_lc).cloned()
}

/// The provider's full catalog listing (unordered, uncurated — [`crate::list_chat_models`]
/// applies the picker's curation passes).
pub(crate) fn catalog_models(kind: ProviderKind) -> Vec<CatalogModel> {
    let Some((catalog, catalog_id)) = snapshot(kind) else {
        return Vec::new();
    };
    catalog
        .get(catalog_id)
        .map(|models| models.values().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_parses_into_a_usable_catalog() {
        // A broken or accidentally emptied snapshot must fail loudly here, not silently degrade
        // the picker to native-only and resolution to the LiteLLM table.
        for kind in ProviderKind::ALL {
            if kind.profile().catalog_id.is_some() {
                assert!(
                    catalog_models(kind).len() >= 3,
                    "{} catalog suspiciously small",
                    kind.id()
                );
            }
        }
        assert!(catalog_models(ProviderKind::Ollama).is_empty());
    }

    #[test]
    fn lookup_reads_window_vision_and_chat_from_the_data() {
        let model = catalog_lookup(ProviderKind::Openai, "gpt-5.6-sol").expect("in snapshot");
        assert_eq!(model.id, "gpt-5.6-sol");
        assert!(model.context.is_some_and(|context| context >= 400_000));
        assert!(model.vision, "gpt-5.6 line takes image input");
        assert!(model.chat);
        assert!(model.release_date.is_some());

        // Case-insensitive: MiniMax ids are mixed-case in the catalog.
        let minimax = catalog_lookup(ProviderKind::Minimax, "minimax-m3").expect("in snapshot");
        assert_eq!(minimax.id, "MiniMax-M3");

        assert!(catalog_lookup(ProviderKind::Openai, "no-such-model").is_none());
        assert!(catalog_lookup(ProviderKind::Ollama, "gpt-oss:20b").is_none());
    }

    #[test]
    fn non_chat_lines_are_marked_not_dropped() {
        // Image/audio models stay in the catalog (resolution may still want their window) but
        // carry chat=false so the picker can exclude them.
        let image = catalog_lookup(ProviderKind::Openai, "gpt-image-2").expect("in snapshot");
        assert!(!image.chat);
    }

    #[test]
    fn reasoning_capability_and_ceiling_come_from_the_data() {
        // gpt-5.6 line: reasoning, effort ceiling `max`.
        let sol = catalog_lookup(ProviderKind::Openai, "gpt-5.6-sol").expect("in snapshot");
        assert!(sol.reasoning);
        assert_eq!(sol.reasoning_effort_max.as_deref(), Some("max"));

        // o3: reasoning, but its ceiling is only `high`.
        let o3 = catalog_lookup(ProviderKind::Openai, "o3").expect("in snapshot");
        assert!(o3.reasoning);
        assert_eq!(o3.reasoning_effort_max.as_deref(), Some("high"));

        // gpt-4o: not a reasoning model, no effort levels.
        let omni = catalog_lookup(ProviderKind::Openai, "gpt-4o").expect("in snapshot");
        assert!(!omni.reasoning);
        assert_eq!(omni.reasoning_effort_max, None);
    }

    #[test]
    fn highest_effort_is_rank_ordered_not_position_ordered() {
        // Even shuffled, the highest rank wins; an unrecognized level never masquerades as top.
        assert_eq!(
            highest_effort(&["high".into(), "max".into(), "low".into()]),
            Some("max".into())
        );
        assert_eq!(
            highest_effort(&["low".into(), "future-mega".into(), "high".into()]),
            Some("high".into())
        );
        assert_eq!(highest_effort(&[]), None);
    }
}
