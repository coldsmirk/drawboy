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

use crate::config::ReasoningEffort;
use crate::http_client::SharedHttpClient;
use crate::management::{ManagementError, ManagementRequest, fetch_text};
use crate::provider::ProviderKind;
use crate::usage::{PriceTier, Pricing, Rates};

static SNAPSHOT_RAW: &str = include_str!("models-dev.json");

const SOURCE_URL: &str = "https://models.dev/api.json";
/// How long a successful runtime fetch stays authoritative. models.dev syncs upstream hourly;
/// refreshing a few times a day keeps "released this week" models current without hammering it.
const FRESH_FOR: Duration = Duration::from_secs(3 * 60 * 60);
/// Back-off after a failed fetch, so an offline deployment stalls one request per minute at
/// worst, not every settings interaction.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The full api.json is ~3MB; give slow links room.
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// One catalog model, trimmed to what drawboy consumes.
#[derive(Debug, Clone)]
pub struct CatalogModel {
    /// The provider's real, callable model id (original casing).
    pub id: String,
    /// Human display name (`GPT-5.6 Sol`).
    pub name: String,
    /// `limit.context` — the model's context window, when the catalog knows it.
    pub context: Option<u32>,
    /// `limit.output` — the most tokens one reply may carry, when the catalog knows it.
    pub max_output: Option<u32>,
    /// Whether `modalities.input` includes `image`.
    pub vision: bool,
    /// Whether this is a plain chat model: `modalities.output` is exactly `["text"]` — filters
    /// image/audio/realtime lines out of the picker wholesale. models.dev has no `mode` field
    /// and marks embeddings as text-output too (verified 2026-07-15), so those are excluded by
    /// name — the only text-output non-chat family in its data.
    pub chat: bool,
    /// Whether the model reasons (`reasoning: true`) — the gate for requesting reasoning output.
    pub reasoning: bool,
    /// The reasoning-effort levels the model accepts (`reasoning_options`'s `effort` values),
    /// ascending; empty when it exposes none. Level names drawboy does not know are dropped.
    pub effort_levels: Vec<ReasoningEffort>,
    /// `release_date` (`YYYY-MM-DD`), used to sort the picker newest-first.
    pub release_date: Option<String>,
    /// `tool_call` — whether the model supports tool calling (`None` when the catalog does not
    /// say). Every drawboy turn sends tools, so a model without it is not admissible.
    pub tool_call: Option<bool>,
    /// `temperature` — whether the model accepts a sampling temperature (`None` when the catalog
    /// does not say).
    pub temperature: Option<bool>,
    /// List prices, when the catalog has them.
    pub pricing: Option<Pricing>,
}

impl CatalogModel {
    /// Whether the model can serve as the assistant: a plain chat model that is not known to
    /// lack tool calling.
    pub fn admissible(&self) -> bool {
        self.chat && self.tool_call != Some(false)
    }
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
    #[serde(default)]
    tool_call: Option<bool>,
    #[serde(default)]
    temperature: Option<bool>,
    #[serde(default)]
    cost: Option<serde_json::Value>,
}

/// A model's list prices from its `cost` object, read tolerantly: the trimmed snapshot writes
/// tiers as `{above_prompt_tokens, …}`, the raw models.dev document as `{tier: {type: "context",
/// size}, …}` (or, for older entries, a single `context_over_200k` card). A malformed card is
/// skipped — pricing is advisory and must never fail the catalog.
fn parse_pricing(cost: &serde_json::Value) -> Option<Pricing> {
    fn rates(card: &serde_json::Value) -> Option<Rates> {
        Some(Rates {
            input: card.get("input")?.as_f64()?,
            output: card.get("output")?.as_f64()?,
            cache_read: card.get("cache_read").and_then(serde_json::Value::as_f64),
            cache_write: card.get("cache_write").and_then(serde_json::Value::as_f64),
        })
    }
    let base = rates(cost)?;
    let mut tiers: Vec<PriceTier> = cost
        .get("tiers")
        .and_then(serde_json::Value::as_array)
        .map(|tiers| {
            tiers
                .iter()
                .filter_map(|tier| {
                    let above = tier
                        .get("above_prompt_tokens")
                        .and_then(serde_json::Value::as_u64)
                        .or_else(|| {
                            let bound = tier.get("tier")?;
                            (bound.get("type")?.as_str()? == "context")
                                .then(|| bound.get("size")?.as_u64())
                                .flatten()
                        })?;
                    Some(PriceTier {
                        above_prompt_tokens: above,
                        rates: rates(tier)?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if tiers.is_empty()
        && let Some(card) = cost.get("context_over_200k").and_then(rates)
    {
        tiers.push(PriceTier {
            above_prompt_tokens: 200_000,
            rates: card,
        });
    }
    tiers.sort_by_key(|tier| tier.above_prompt_tokens);
    Some(Pricing { base, tiers })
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
    #[serde(default)]
    output: Option<u64>,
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
                        max_output: model
                            .limit
                            .output
                            .filter(|output| *output > 0)
                            .map(|output| u32::try_from(output).unwrap_or(u32::MAX)),
                        vision: model.modalities.input.iter().any(|m| m == "image"),
                        chat: model.modalities.output == ["text"]
                            && !model_id.to_ascii_lowercase().contains("embedding"),
                        reasoning: model.reasoning,
                        effort_levels: model
                            .reasoning_options
                            .iter()
                            .find(|option| option.kind == "effort")
                            .map(|option| effort_levels(&option.values))
                            .unwrap_or_default(),
                        release_date: model.release_date.clone(),
                        tool_call: model.tool_call,
                        temperature: model.temperature,
                        pricing: model.cost.as_ref().and_then(parse_pricing),
                    },
                )
            })
            .collect();
        catalog.insert(id.to_owned(), models);
    }
    (!catalog.is_empty()).then_some(catalog)
}

/// The known effort levels among `values`, ascending and deduplicated (`none` — "reasoning off" —
/// is not an effort level; unknown future names are dropped rather than guessed at).
fn effort_levels(values: &[String]) -> Vec<ReasoningEffort> {
    let mut levels: Vec<ReasoningEffort> = values
        .iter()
        .filter_map(|value| ReasoningEffort::parse(value))
        .collect();
    levels.sort();
    levels.dedup();
    levels
}

/// Refresh the runtime layer if it is due (TTL expired, or still on the snapshot), over the
/// host's HTTP client. Cheap no-op when fresh; a failure keeps the current data and backs off.
/// Call this at the top of the settings endpoints (and anywhere else that wants day-fresh model
/// data) — never required for correctness, the embedded snapshot always serves.
pub async fn refresh_model_catalog(http: &SharedHttpClient) {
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

    match fetch_catalog(http).await {
        Ok(catalog) => {
            let mut state = STATE.write().expect("catalog lock poisoned");
            if plausible_replacement(&state.catalog, &catalog) {
                state.catalog = Arc::new(catalog);
                state.refreshed_at = Some(Instant::now());
            } else {
                tracing::warn!(
                    "models.dev returned a catalog that lost providers or most of their models; \
                     keeping the previous catalog"
                );
            }
        }
        Err(error) => {
            tracing::debug!(%error, "models.dev refresh failed; serving the previous catalog");
        }
    }
}

/// Whether a refreshed catalog may replace the current one: it must still cover every provider the
/// current one covers, with at least half of each provider's models. A truncated or reshaped
/// upstream document must not silently shrink the picker and the resolution data.
fn plausible_replacement(current: &Catalog, fresh: &Catalog) -> bool {
    current.iter().all(|(provider, models)| {
        fresh
            .get(provider)
            .is_some_and(|fresh_models| fresh_models.len() * 2 >= models.len())
    })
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

async fn fetch_catalog(http: &SharedHttpClient) -> Result<Catalog, ManagementError> {
    let raw = fetch_text(http, ManagementRequest::get(SOURCE_URL), FETCH_TIMEOUT).await?;
    parse_catalog(&raw).ok_or_else(|| {
        ManagementError::Malformed("models.dev response did not parse as a catalog".to_owned())
    })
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
    fn reasoning_capability_and_effort_levels_come_from_the_data() {
        // gpt-5.6 line: reasoning, efforts up to `max`.
        let sol = catalog_lookup(ProviderKind::Openai, "gpt-5.6-sol").expect("in snapshot");
        assert!(sol.reasoning);
        assert_eq!(sol.effort_levels.last(), Some(&ReasoningEffort::Max));

        // o3: reasoning, but its ceiling is only `high`.
        let o3 = catalog_lookup(ProviderKind::Openai, "o3").expect("in snapshot");
        assert!(o3.reasoning);
        assert_eq!(o3.effort_levels.last(), Some(&ReasoningEffort::High));

        // gpt-4o: not a reasoning model, no effort levels.
        let omni = catalog_lookup(ProviderKind::Openai, "gpt-4o").expect("in snapshot");
        assert!(!omni.reasoning);
        assert!(omni.effort_levels.is_empty());
    }

    #[test]
    fn effort_levels_are_ordered_and_unknown_names_dropped() {
        assert_eq!(
            effort_levels(&["high".into(), "max".into(), "low".into(), "none".into()]),
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        assert_eq!(
            effort_levels(&["low".into(), "future-mega".into(), "low".into()]),
            vec![ReasoningEffort::Low]
        );
        assert!(effort_levels(&[]).is_empty());
    }

    #[test]
    fn output_limits_tools_temperature_and_prices_come_from_the_data() {
        let sonnet =
            catalog_lookup(ProviderKind::Anthropic, "claude-sonnet-5").expect("in snapshot");
        assert_eq!(sonnet.max_output, Some(128_000));
        assert_eq!(sonnet.tool_call, Some(true));
        assert!(sonnet.admissible());
        let pricing = sonnet.pricing.expect("priced");
        assert!(pricing.base.input > 0.0 && pricing.base.output > 0.0);

        let flagship = catalog_lookup(ProviderKind::Openai, "gpt-5.6").expect("in snapshot");
        assert_eq!(flagship.temperature, Some(false));
        let pricing = flagship.pricing.expect("priced");
        assert!(!pricing.tiers.is_empty(), "gpt-5.6 has a long-context tier");
    }

    #[test]
    fn pricing_parses_both_the_snapshot_and_the_raw_document_shapes() {
        let snapshot = serde_json::json!({
            "input": 4.0, "output": 20.0, "cache_read": 0.4,
            "tiers": [{"above_prompt_tokens": 272000, "input": 8.0, "output": 30.0}],
        });
        let raw = serde_json::json!({
            "input": 4.0, "output": 20.0, "cache_read": 0.4,
            "tiers": [{"input": 8.0, "output": 30.0, "tier": {"type": "context", "size": 272000}}],
        });
        assert_eq!(parse_pricing(&snapshot), parse_pricing(&raw));
        let legacy = serde_json::json!({
            "input": 1.0, "output": 2.0, "context_over_200k": {"input": 2.0, "output": 4.0},
        });
        assert_eq!(
            parse_pricing(&legacy).unwrap().tiers[0].above_prompt_tokens,
            200_000
        );
        assert_eq!(parse_pricing(&serde_json::json!({"input": 1.0})), None);
    }

    #[test]
    fn a_shrunken_refresh_is_not_plausible() {
        let current = parse_catalog(SNAPSHOT_RAW).unwrap();
        assert!(plausible_replacement(&current, &current));
        let mut shrunk = current.clone();
        shrunk.remove("anthropic");
        assert!(!plausible_replacement(&current, &shrunk));
        let mut thinned = current.clone();
        let openai = thinned.get_mut("openai").unwrap();
        let keep: Vec<String> = openai.keys().take(2).cloned().collect();
        openai.retain(|id, _| keep.contains(id));
        assert!(!plausible_replacement(&current, &thinned));
    }
}
