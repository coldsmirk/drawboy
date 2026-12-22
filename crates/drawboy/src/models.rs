//! Live model listing for the settings page's model picker — never a hardcoded list. Two
//! sources, clear precedence: the provider's own `/models` endpoint (queried with the
//! operator's key) is the ground truth for *what this account can reach*; the models.dev
//! catalog ([`crate::catalog`]) is the metadata and admission oracle, and the keyless / native-
//! failure fallback — the picker always has data, a key only calibrates it to the account.
//!
//! A server at an endpoint the operator names ([`crate::ProviderKind::OpenaiCompatible`]) is the
//! exception: it serves exactly the models its operator deployed, under names no catalog knows,
//! so its own list is the answer, uncurated, with the window it reports for each.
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

use serde_json::Value;
use url::Url;

use crate::api_key::ApiKey;
use crate::catalog::{CatalogModel, catalog_lookup, catalog_models};
use crate::http_client::SharedHttpClient;
use crate::management::{ManagementError, ManagementRequest, fetch_json};
use crate::model::{MODEL_WINDOWS, table_lookup};
use crate::probe::list_ollama_models;
use crate::provider::{ModelsEndpoint, ProviderKind};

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
#[non_exhaustive]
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
#[non_exhaustive]
pub struct ModelListing {
    pub models: Vec<ModelOption>,
    pub source: &'static str,
}

/// List the models the draft configuration should offer, curated to the latest chat models.
/// `base_url` is the operator's endpoint override (proxy/region); `None` uses the provider's
/// default — the same base the chat client composes on. With a non-empty `api_key` the
/// provider's own `/models` is queried first (account ground truth); without one, or when the
/// endpoint is unreachable or yields nothing usable, the models.dev catalog serves instead —
/// the picker degrades in provenance, never to empty. A local instance is asked for what it holds,
/// uncurated.
pub async fn list_chat_models(
    http: &SharedHttpClient,
    kind: ProviderKind,
    base_url: Option<&str>,
    api_key: &ApiKey,
) -> Result<ModelListing, ManagementError> {
    let profile = kind.profile();
    if profile.requires_endpoint {
        let base = kind.api_base(base_url);
        let request = ManagementRequest::get(format!("{base}/models")).optional_bearer(api_key);
        let value = fetch_json(http, request).await?;
        return Ok(ModelListing {
            models: served_models(&value),
            source: "provider",
        });
    }
    if profile.models_endpoint == ModelsEndpoint::LocalTags {
        let tags = list_ollama_models(http, base_url, api_key).await?;
        return Ok(ModelListing {
            models: tags
                .into_iter()
                .map(|id| ModelOption {
                    id,
                    name: None,
                    context: None,
                    release_date: None,
                })
                .collect(),
            source: "provider",
        });
    }

    if !api_key.is_empty() {
        let base = kind.api_base(base_url);
        let native = match profile.models_endpoint {
            ModelsEndpoint::OpenAiCompat => fetch_openai_compat(http, &base, api_key).await,
            ModelsEndpoint::Anthropic => fetch_anthropic(http, &base, api_key).await,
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
                tracing::debug!(%error, provider = profile.id, "native model listing failed");
            }
        }
    }

    let ids: Vec<String> = catalog_models(kind)
        .into_iter()
        .filter(CatalogModel::admissible)
        .map(|model| model.id)
        .collect();
    if ids.is_empty() {
        return Err(ManagementError::Unsupported(format!(
            "no model catalog available for provider '{}'",
            profile.id
        )));
    }
    Ok(ModelListing {
        models: curate(kind, ids),
        source: "catalog",
    })
}

/// `GET {base}/models` with `Authorization: Bearer` → `{ "data": [{ "id": … }] }`. OpenAI and
/// DeepSeek/MiniMax document exactly this; Z.ai is OpenAI-compatible by convention. Many
/// OpenAI-compatible proxies serve chat on `{base}/…` but the listing only under `/v1`, so a
/// failed first try retries at `{base}/v1/models` (reporting the first error if both fail).
async fn fetch_openai_compat(
    http: &SharedHttpClient,
    base: &str,
    api_key: &ApiKey,
) -> Result<Vec<String>, ManagementError> {
    let route = |url: String| async move {
        fetch_json(http, ManagementRequest::get(url).bearer(api_key))
            .await
            .map(|value| parse_ids(&value))
    };
    let first = route(format!("{base}/models")).await;
    match first {
        Err(error) if !base.ends_with("/v1") => {
            route(format!("{base}/v1/models")).await.map_err(|_| error)
        }
        _ => first,
    }
}

/// `GET {base}/v1/models` with `x-api-key` + `anthropic-version`, `after_id`-paginated (the
/// chat client's base URL carries no `/v1`, so it is appended here).
async fn fetch_anthropic(
    http: &SharedHttpClient,
    base: &str,
    api_key: &ApiKey,
) -> Result<Vec<String>, ManagementError> {
    let mut ids = Vec::new();
    let mut after_id: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![("limit", "1000")];
        if let Some(after) = &after_id {
            query.push(("after_id", after.as_str()));
        }
        let url = Url::parse_with_params(&format!("{base}/v1/models"), &query)
            .map_err(|error| ManagementError::Unreachable(format!("{base}: {error}")))?;
        let request = ManagementRequest::get(url)
            .header("x-api-key", api_key.expose())
            .header("anthropic-version", "2023-06-01");
        let value = fetch_json(http, request).await?;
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

/// What a compatible server lists, as it lists it: every id, sorted, with the window it reports
/// (vLLM and SGLang `max_model_len`, others `context_length`).
fn served_models(value: &Value) -> Vec<ModelOption> {
    let mut models: Vec<ModelOption> = value
        .get("data")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let id = entry.get("id").and_then(Value::as_str)?.to_owned();
                    let context = ["max_model_len", "context_length", "max_context_length"]
                        .into_iter()
                        .find_map(|key| entry.get(key).and_then(Value::as_u64))
                        .filter(|tokens| *tokens > 0)
                        .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX));
                    Some(ModelOption {
                        id,
                        name: None,
                        context,
                        release_date: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    models.sort_by_key(|model| model.id.to_ascii_lowercase());
    models.dedup_by(|a, b| a.id == b.id);
    models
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
        .filter(CatalogModel::admissible)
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

/// Chat-capable: the catalog's verdict is authoritative when it knows the id (it also *rejects*
/// image/audio lines whose window the resolution layer would happily serve, and models known to
/// lack tool calling — every turn sends tools); otherwise
/// a static-table hit ([`table_lookup`]), or a family either data source knows chat models in
/// (admits versions newer than both).
fn is_chat_model(kind: ProviderKind, catalog_families: &HashSet<String>, id: &str) -> bool {
    let id_lc = id.to_ascii_lowercase();
    if let Some(model) = catalog_lookup(kind, &id_lc) {
        return model.admissible();
    }
    let family = shape_of(&id_lc).0;
    table_lookup(kind, &id_lc).is_some()
        || TABLE_FAMILIES.contains(&family)
        || catalog_families.contains(&family)
}

/// The newest undated model of `anchor`'s family the catalog lists for `kind` — `anchor` itself
/// when the catalog knows none newer. How a provider's flagship default follows releases
/// ([`ProviderKind::default_model`]).
pub(crate) fn latest_of_family(kind: ProviderKind, anchor: &str) -> String {
    let (family, anchor_version) = shape_of(anchor);
    catalog_models(kind)
        .into_iter()
        .filter(|model| {
            model.admissible() && strip_dated_suffix(&model.id.to_ascii_lowercase()).is_none()
        })
        .filter_map(|model| {
            let (model_family, version) = shape_of(&model.id);
            (model_family == family && version > anchor_version).then_some((version, model.id))
        })
        .max_by(|(a, a_id), (b, b_id)| a.cmp(b).then_with(|| b_id.cmp(a_id)))
        .map_or_else(|| anchor.to_owned(), |(_, id)| id)
}

/// A trailing release-date marker (`-20250918`, `-2024-08-06`, OpenAI's `-1106` style): the
/// stripped alias. Used together with a "the alias is also listed" check in the dedup pass —
/// which is what keeps the generous 4-digit form safe — and as the catalog lookup's fallback
/// equivalence ([`crate::resolve_model`] resolves a dated id through its alias).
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

    #[test]
    fn a_compatible_server_lists_what_it_serves_uncurated() {
        let listed = served_models(&serde_json::json!({"data": [
            {"id": "my-finetune", "object": "model"},
            {"id": "Qwen/Qwen3-32B", "max_model_len": 40_960},
            {"id": "qwen3-8b", "context_length": 32_768},
            {"id": "my-finetune"},
            {"object": "model"},
        ]}));
        let ids: Vec<&str> = listed.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["my-finetune", "Qwen/Qwen3-32B", "qwen3-8b"]);
        assert_eq!(listed[1].context, Some(40_960));
        assert_eq!(listed[2].context, Some(32_768));
        assert_eq!(listed[0].context, None);
    }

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
        let listing = list_chat_models(
            &SharedHttpClient::reqwest(),
            ProviderKind::Zai,
            None,
            &ApiKey::default(),
        )
        .await
        .expect("catalog");
        assert_eq!(listing.source, "catalog");
        let ids: Vec<&str> = listing
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect();
        assert!(ids.contains(&"glm-5.3"), "got {ids:?}");
        assert!(!ids.contains(&"glm-5.2"), "5.2 superseded: {ids:?}");
        // Newest-first ordering.
        let dates: Vec<&str> = listing
            .models
            .iter()
            .filter_map(|model| model.release_date.as_deref())
            .collect();
        assert!(dates.windows(2).all(|pair| pair[0] >= pair[1]), "{dates:?}");
    }

    #[test]
    fn the_latest_of_a_family_follows_the_catalog() {
        // A newer version of the anchor's family wins; a sibling family never does.
        assert_eq!(latest_of_family(ProviderKind::Zai, "glm-5.1"), "glm-5.3");
        assert_eq!(
            latest_of_family(ProviderKind::Anthropic, "claude-fable-5"),
            "claude-fable-5-1"
        );
        // Nothing newer: the anchor itself, even when the catalog does not list it.
        assert_eq!(latest_of_family(ProviderKind::Zai, "glm-9"), "glm-9");
        assert_eq!(
            latest_of_family(ProviderKind::Ollama, "gpt-oss:20b"),
            "gpt-oss:20b"
        );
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
