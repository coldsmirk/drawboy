//! Live model listing for the settings page's model picker — never a hardcoded list. Two
//! sources, clear precedence: the provider's own `/models` endpoint (queried with the
//! operator's key) is the ground truth for *what this account can reach*; the models.dev
//! catalog ([`crate::catalog`]) is the metadata and admission oracle, and the keyless / native-
//! failure fallback — the picker always has data, a key only calibrates it to the account.
//!
//! Either source's raw ids go through the same three curation passes:
//! 1. **chat filter** — the catalog's modality verdict when it knows the id (text-out models
//!    only — image/audio/realtime lines drop wholesale); otherwise a hit in the embedded
//!    LiteLLM table, or a *family skeleton* match against either source's known chat families
//!    (which admits a brand-new version the data hasn't caught up with: a `claude-opus-4-9` is
//!    admitted because `claude-opus` is a known family);
//! 2. **dated-alias dedup** — a `x-20250918` / `x-2024-08-06` snapshot id drops when the bare
//!    `x` alias is also listed (the alias tracks the vendor's updates, the snapshot goes stale);
//! 3. **latest-per-family reduce** — within one family (same non-numeric skeleton) only the
//!    highest version survives: `claude-opus-4-7` disappears once `claude-opus-4-8` exists.
//!
//! Survivors are enriched with the catalog's display name / context window / release date and
//! sorted newest-first.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use serde_json::Value;

use crate::catalog::{catalog_lookup, catalog_models};
use crate::model::{MODEL_WINDOWS, table_lookup};
use crate::provider::{ModelsEndpoint, ProviderKind};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Anthropic pages at up to 1000 models; more pages than this means a runaway loop, not a
/// catalog.
const MAX_PAGES: usize = 5;

/// Every family skeleton the embedded table knows a chat model for (the key's last path
/// segment, shaped by [`shape_of`]) — the admission set for models newer than the snapshot.
static TABLE_FAMILIES: LazyLock<HashSet<String>> = LazyLock::new(|| {
    MODEL_WINDOWS
        .keys()
        .map(|key| shape_of(key.rsplit('/').next().unwrap_or(key)).0)
        .collect()
});

/// One picker entry: the callable id, plus whatever the models.dev catalog knows about it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelOption {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
}

/// A curated listing and where its ids came from: `provider` (the account's own catalog) or
/// `catalog` (models.dev — no key, or the native endpoint failed).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelListing {
    pub models: Vec<ModelOption>,
    pub source: &'static str,
}

/// List the models the draft configuration should offer, curated to the latest chat models.
/// `base_url` is the operator's endpoint override (proxy/region); `None` uses the provider's
/// default — the same base the chat client composes on. With a non-empty `api_key` the
/// provider's own `/models` is queried first (account ground truth); without one, or when the
/// endpoint is unreachable or yields nothing usable, the models.dev catalog serves instead —
/// the picker degrades in provenance, never to empty.
pub async fn list_chat_models(
    kind: ProviderKind,
    base_url: Option<&str>,
    api_key: &str,
) -> Result<ModelListing, String> {
    let profile = kind.profile();
    if profile.models_endpoint == ModelsEndpoint::LocalTags {
        return Err(format!(
            "provider '{}' lists models from its local instance, not a cloud catalog",
            profile.id
        ));
    }

    if !api_key.is_empty() {
        let base = base_url
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(profile.default_base_url)
            .trim_end_matches('/')
            .to_owned();
        let native = match profile.models_endpoint {
            ModelsEndpoint::OpenAiCompat => fetch_openai_compat(&base, api_key).await,
            ModelsEndpoint::Anthropic => fetch_anthropic(&base, api_key).await,
            ModelsEndpoint::LocalTags => unreachable!("handled above"),
        };
        match native {
            Ok(ids) => {
                let models = curate(kind, ids);
                if !models.is_empty() {
                    return Ok(ModelListing {
                        models,
                        source: "provider",
                    });
                }
                // A reachable endpoint whose whole catalog failed curation (a proxy zoo of ids
                // nothing recognizes) reads as "no data", not "no models".
            }
            Err(error) => {
                tracing::debug!(error, provider = profile.id, "native model listing failed");
            }
        }
    }

    let ids: Vec<String> = catalog_models(kind)
        .into_iter()
        .filter(|model| model.chat)
        .map(|model| model.id)
        .collect();
    if ids.is_empty() {
        return Err(format!(
            "no model catalog available for provider '{}'",
            profile.id
        ));
    }
    Ok(ModelListing {
        models: curate(kind, ids),
        source: "catalog",
    })
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to initialize HTTP client: {error}"))
}

/// `GET {base}/models` with `Authorization: Bearer` → `{ "data": [{ "id": … }] }`. OpenAI and
/// DeepSeek/MiniMax document exactly this; Z.ai is OpenAI-compatible by convention. Many
/// OpenAI-compatible proxies serve chat on `{base}/…` but the listing only under `/v1`, so a
/// failed first try retries at `{base}/v1/models` (reporting the first error if both fail).
async fn fetch_openai_compat(base: &str, api_key: &str) -> Result<Vec<String>, String> {
    let first = fetch_openai_compat_route(&format!("{base}/models"), api_key).await;
    match first {
        Err(ref error) if !base.ends_with("/v1") => {
            let retried = fetch_openai_compat_route(&format!("{base}/v1/models"), api_key).await;
            retried.map_err(|_| error.clone())
        }
        _ => first,
    }
}

async fn fetch_openai_compat_route(url: &str, api_key: &str) -> Result<Vec<String>, String> {
    let value: Value = http_client()?
        .get(url)
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|error| format!("failed to reach the provider: {error}"))?
        .error_for_status()
        .map_err(|error| format!("the provider rejected the model listing: {error}"))?
        .json()
        .await
        .map_err(|error| format!("failed to parse the model listing: {error}"))?;
    Ok(parse_ids(&value))
}

/// `GET {base}/v1/models` with `x-api-key` + `anthropic-version`, `after_id`-paginated (the
/// chat client's base URL carries no `/v1`, so it is appended here).
async fn fetch_anthropic(base: &str, api_key: &str) -> Result<Vec<String>, String> {
    let client = http_client()?;
    let mut ids = Vec::new();
    let mut after_id: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut request = client
            .get(format!("{base}/v1/models"))
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .query(&[("limit", "1000")]);
        if let Some(after) = &after_id {
            request = request.query(&[("after_id", after.as_str())]);
        }
        let value: Value = request
            .send()
            .await
            .map_err(|error| format!("failed to reach the provider: {error}"))?
            .error_for_status()
            .map_err(|error| format!("the provider rejected the model listing: {error}"))?
            .json()
            .await
            .map_err(|error| format!("failed to parse the model listing: {error}"))?;
        ids.extend(parse_ids(&value));
        if !value
            .get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            break;
        }
        after_id = value
            .get("last_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if after_id.is_none() {
            break;
        }
    }
    Ok(ids)
}

fn parse_ids(value: &Value) -> Vec<String> {
    value
        .get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The three curation passes (module doc), then catalog enrichment and newest-first ordering.
/// Ids keep their original casing; all matching is done on the lowercased form.
fn curate(kind: ProviderKind, ids: Vec<String>) -> Vec<ModelOption> {
    let catalog_families: HashSet<String> = catalog_models(kind)
        .into_iter()
        .filter(|model| model.chat)
        .map(|model| shape_of(&model.id).0)
        .collect();
    let mut ids: Vec<String> = ids
        .into_iter()
        .filter(|id| is_chat_model(kind, &catalog_families, id))
        .collect();

    let listed: HashSet<String> = ids.iter().map(|id| id.to_ascii_lowercase()).collect();
    ids.retain(|id| {
        strip_dated_suffix(&id.to_ascii_lowercase()).is_none_or(|alias| !listed.contains(&alias))
    });

    let mut best: HashMap<String, (Vec<Vec<u64>>, String)> = HashMap::new();
    for id in ids {
        let (family, version) = shape_of(&id);
        match best.entry(family) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert((version, id));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let (held, held_id) = slot.get();
                // Strictly-higher wins; on an exact version tie the lexicographically smaller
                // id is kept for determinism.
                if version > *held || (version == *held && id < *held_id) {
                    slot.insert((version, id));
                }
            }
        }
    }

    let mut out: Vec<ModelOption> = best.into_values().map(|(_, id)| enrich(kind, id)).collect();
    // Newest first (undated entries last), then case-insensitive id for determinism.
    out.sort_unstable_by(|a, b| {
        b.release_date
            .cmp(&a.release_date)
            .then_with(|| a.id.to_ascii_lowercase().cmp(&b.id.to_ascii_lowercase()))
    });
    out
}

/// Attach what the catalog knows about a surviving id (nothing, for ids only the account
/// offers — they still list, just bare).
fn enrich(kind: ProviderKind, id: String) -> ModelOption {
    match catalog_lookup(kind, &id.to_ascii_lowercase()) {
        Some(model) => ModelOption {
            name: Some(model.name),
            context: model.context,
            release_date: model.release_date,
            id,
        },
        None => ModelOption {
            id,
            name: None,
            context: None,
            release_date: None,
        },
    }
}

/// Chat-capable: the catalog's modality verdict is authoritative when it knows the id (it also
/// *rejects* image/audio lines whose window the resolution layer would happily serve); otherwise
/// a static-table hit ([`table_lookup`]), or a family either data source knows chat models in
/// (admits versions newer than both).
fn is_chat_model(kind: ProviderKind, catalog_families: &HashSet<String>, id: &str) -> bool {
    let id_lc = id.to_ascii_lowercase();
    if let Some(model) = catalog_lookup(kind, &id_lc) {
        return model.chat;
    }
    let family = shape_of(&id_lc).0;
    table_lookup(kind, &id_lc).is_some()
        || TABLE_FAMILIES.contains(&family)
        || catalog_families.contains(&family)
}

/// A trailing release-date marker (`-20250918`, `-2024-08-06`, OpenAI's `-1106` style): the
/// stripped alias. Used together with a "the alias is also listed" check in the dedup pass —
/// which is what keeps the generous 4-digit form safe — and as the catalog lookup's fallback
/// equivalence ([`crate::model::lookup`]).
pub(crate) fn strip_dated_suffix(id_lc: &str) -> Option<String> {
    let (alias, suffix) = id_lc.rsplit_once('-')?;
    if suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(alias.to_owned());
    }
    if suffix.len() == 2
        && suffix.bytes().all(|byte| byte.is_ascii_digit())
        && let Some((alias, month)) = alias.rsplit_once('-')
        && month.len() == 2
        && month.bytes().all(|byte| byte.is_ascii_digit())
        && let Some((alias, year)) = alias.rsplit_once('-')
        && year.len() == 4
        && year.starts_with("20")
    {
        return Some(alias.to_owned());
    }
    if suffix.len() == 4 && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(alias.to_owned());
    }
    None
}

/// An id's (family skeleton, version) shape. Tokens split on `-`/`_`; a token of the form
/// `[alpha][digits.digits][alpha]` contributes its letters to the skeleton and its numbers to
/// the version (so `gpt-4o` → family `gpt-o` version `[[4]]`, keeping the omni line distinct
/// from `gpt-5.5` → family `gpt` `[[5,5]]`, and `deepseek-v3.2` folds onto the same `deepseek-v`
/// family as `deepseek-v4`). Version vectors compare lexicographically, so `4-8 > 4-7`,
/// `5.5 > 5`, and a bare `4` loses to `4-8`.
fn shape_of(id: &str) -> (String, Vec<Vec<u64>>) {
    let id = id.to_ascii_lowercase();
    let mut family: Vec<&str> = Vec::new();
    let mut version: Vec<Vec<u64>> = Vec::new();
    for token in id.split(['-', '_']) {
        if token.is_empty() {
            continue;
        }
        let alpha_end = token
            .find(|ch: char| !ch.is_ascii_alphabetic())
            .unwrap_or(token.len());
        let (pre, rest) = token.split_at(alpha_end);
        let numeric_end = rest
            .find(|ch: char| !ch.is_ascii_digit() && ch != '.')
            .unwrap_or(rest.len());
        let (numeric, post) = rest.split_at(numeric_end);
        let parsed: Vec<u64> = numeric
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect();
        // Anything beyond alpha-number-alpha (or a number that parses to nothing) is an opaque
        // family token — better to over-separate families than to merge strangers.
        if parsed.is_empty() || post.contains(|ch: char| !ch.is_ascii_alphabetic()) {
            family.push(token);
            continue;
        }
        if !pre.is_empty() {
            family.push(pre);
        }
        version.push(parsed);
        if !post.is_empty() {
            family.push(post);
        }
    }
    (family.join("-"), version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curated(kind: ProviderKind, ids: &[&str]) -> Vec<String> {
        curate(kind, ids.iter().map(|id| (*id).to_owned()).collect())
            .into_iter()
            .map(|option| option.id)
            .collect()
    }

    #[test]
    fn shape_splits_families_from_versions() {
        assert_eq!(
            shape_of("claude-opus-4-8"),
            ("claude-opus".into(), vec![vec![4], vec![8]])
        );
        assert_eq!(shape_of("gpt-5.5"), ("gpt".into(), vec![vec![5, 5]]));
        // Letter-bearing version tokens keep the product line in the family: the omni `o`,
        // vision `v`, and the `v`-prefixed release number.
        assert_eq!(shape_of("gpt-4o"), ("gpt-o".into(), vec![vec![4]]));
        assert_eq!(
            shape_of("gpt-4o-mini"),
            ("gpt-o-mini".into(), vec![vec![4]])
        );
        assert_eq!(shape_of("glm-4.6v"), ("glm-v".into(), vec![vec![4, 6]]));
        assert_eq!(
            shape_of("deepseek-v3.2"),
            ("deepseek-v".into(), vec![vec![3, 2]])
        );
        assert_eq!(shape_of("o3"), ("o".into(), vec![vec![3]]));
        assert_eq!(
            shape_of("MiniMax-M2.5-highspeed"),
            ("minimax-m-highspeed".into(), vec![vec![2, 5]])
        );
        // Version vectors order the way releases do.
        assert!(shape_of("claude-opus-4-8").1 > shape_of("claude-opus-4-7").1);
        assert!(shape_of("glm-5.1").1 > shape_of("glm-5").1);
        assert!(shape_of("claude-sonnet-5").1 > shape_of("claude-sonnet-4-6").1);
    }

    #[test]
    fn dated_suffixes_strip_only_in_known_forms() {
        assert_eq!(
            strip_dated_suffix("claude-haiku-4-5-20251001"),
            Some("claude-haiku-4-5".into())
        );
        assert_eq!(
            strip_dated_suffix("gpt-4o-2024-08-06"),
            Some("gpt-4o".into())
        );
        assert_eq!(
            strip_dated_suffix("gpt-3.5-turbo-1106"),
            Some("gpt-3.5-turbo".into())
        );
        assert_eq!(strip_dated_suffix("claude-opus-4-8"), None);
        assert_eq!(strip_dated_suffix("glm-5.1"), None);
    }

    #[test]
    fn curate_keeps_only_the_latest_of_each_family() {
        // The motivating case: opus 4.7 must not appear once 4.8 exists; the dated haiku
        // snapshot collapses onto its alias; each product line keeps exactly one entry, ordered
        // newest release first (per the catalog's dates).
        let out = curated(
            ProviderKind::Anthropic,
            &[
                "claude-opus-4-8",
                "claude-opus-4-7",
                "claude-opus-4-6",
                "claude-sonnet-5",
                "claude-sonnet-4-6",
                "claude-haiku-4-5",
                "claude-haiku-4-5-20251001",
                "claude-fable-5",
            ],
        );
        assert_eq!(
            out,
            [
                "claude-sonnet-5",
                "claude-fable-5",
                "claude-opus-4-8",
                "claude-haiku-4-5"
            ]
        );
    }

    #[test]
    fn curate_rejects_catalog_known_non_chat_models() {
        // gpt-image-2 is *in* the catalog (the resolution layer may serve its window), but its
        // output modality is image — the picker must not offer it.
        let out = curated(ProviderKind::Openai, &["gpt-image-2", "gpt-5.6"]);
        assert_eq!(out, ["gpt-5.6"]);
    }

    #[test]
    fn curate_enriches_survivors_from_the_catalog() {
        let out = curate(ProviderKind::Openai, vec!["gpt-5.6-sol".to_owned()]);
        let sol = &out[0];
        assert_eq!(sol.name.as_deref(), Some("GPT-5.6 Sol"));
        assert!(sol.context.is_some_and(|context| context >= 1_000_000));
        assert!(sol.release_date.is_some());

        // An id newer than the catalog (known family, unknown version) lists bare, without
        // metadata.
        let out = curate(ProviderKind::Openai, vec!["gpt-7.7".to_owned()]);
        assert_eq!(out.len(), 1);
        assert!(out[0].name.is_none());
    }

    #[tokio::test]
    async fn keyless_listing_serves_the_catalog() {
        // No API key: the picker still has data — models.dev, curated the same way. This is
        // also the degrade path when the native endpoint is unreachable.
        let listing = list_chat_models(ProviderKind::Zai, None, "")
            .await
            .expect("catalog");
        assert_eq!(listing.source, "catalog");
        let ids: Vec<&str> = listing
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect();
        assert!(ids.contains(&"glm-5.2"), "got {ids:?}");
        assert!(!ids.contains(&"glm-5.1"), "5.1 superseded: {ids:?}");
        // Newest-first ordering: the flagship line leads the list.
        assert_eq!(listing.models[0].id, "glm-5.2");
    }

    #[test]
    fn curate_drops_non_chat_catalog_noise() {
        // OpenAI's /models returns the whole zoo; only table-known chat families survive.
        let out = curated(
            ProviderKind::Openai,
            &[
                "gpt-5.5",
                "gpt-4.1",
                "gpt-4o",
                "gpt-4o-mini",
                "whisper-1",
                "text-embedding-3-large",
                "dall-e-3",
                "tts-1-hd",
            ],
        );
        assert!(out.contains(&"gpt-5.5".to_owned()), "got {out:?}");
        assert!(
            !out.contains(&"gpt-4.1".to_owned()),
            "4.1 superseded by 5.5: {out:?}"
        );
        assert!(
            out.contains(&"gpt-4o".to_owned()),
            "the omni line is its own family: {out:?}"
        );
        for noise in [
            "whisper-1",
            "text-embedding-3-large",
            "dall-e-3",
            "tts-1-hd",
        ] {
            assert!(
                !out.contains(&noise.to_owned()),
                "'{noise}' leaked into {out:?}"
            );
        }
    }

    #[test]
    fn curate_admits_versions_newer_than_the_snapshot() {
        // A model the embedded table has never seen is admitted by family skeleton — this is
        // what keeps the picker current between snapshot refreshes.
        let out = curated(
            ProviderKind::Anthropic,
            &[
                "claude-opus-4-9",
                "claude-opus-4-8",
                "totally-unrelated-junk",
            ],
        );
        assert_eq!(out, ["claude-opus-4-9"]);
    }

    #[test]
    fn curate_preserves_original_casing_and_reduces_case_insensitively() {
        let out = curated(
            ProviderKind::Minimax,
            &["MiniMax-M3", "MiniMax-M2.5", "abab6.5s-chat"],
        );
        assert!(out.contains(&"MiniMax-M3".to_owned()), "got {out:?}");
        assert!(
            !out.contains(&"MiniMax-M2.5".to_owned()),
            "M2.5 superseded: {out:?}"
        );
    }
}
