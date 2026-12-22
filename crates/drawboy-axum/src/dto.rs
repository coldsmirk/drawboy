//! The REST wire types (PROTOCOL.md §7): request bodies in, response bodies out. Request bodies
//! refuse unknown fields, so a misspelled field is an error rather than a silent default.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use drawboy::{
    ApiKey, CompactionMode, MemoryKind, MemoryScope, Missing, ModelOption, ModelProfile,
    ProviderKind, ReasoningEffort, UiMessage, UsageSource,
};
use drawboy_host::store::MemoryRecord;
use drawboy_host::{
    Attachment, ChatRequest, Compaction, ConnectionTest, ContextGauge, HostContext, Limits,
    OfferDraft, ProviderDraft, ProviderOverview, SessionCursor, SessionSummary, SessionView,
    Status,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;

/// `POST /chat`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatBody {
    session_id: Option<String>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    attachments: Vec<AttachmentBody>,
    #[serde(default)]
    context: Option<Value>,
    message_id: Option<String>,
    /// A model choice id (`provider/model`); absent = the default.
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentBody {
    media_type: String,
    data: String,
}

impl ChatBody {
    /// The turn this body asks for, under what the host established of its request.
    pub(crate) fn into_request(self, host_context: HostContext) -> ChatRequest {
        let mut request = ChatRequest::new(self.message);
        request.session_id = self.session_id;
        request.attachments = self
            .attachments
            .into_iter()
            .map(|attachment| Attachment::new(attachment.media_type, attachment.data))
            .collect();
        request.context = self.context;
        request.message_id = self.message_id;
        request.model = self.model;
        request.host_context = host_context;
        request
    }
}

/// `POST /sessions/{id}/compact` (optional).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactBody {
    /// The model the fold is for — the one the session's next turn runs on; absent = the default.
    pub(crate) model: Option<String>,
    /// What the host judges the request by, as a chat request's.
    #[serde(default)]
    pub(crate) context: Option<Value>,
}

/// `POST /sessions/{id}/cancel`: the turn to stop, named by the message that started it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelBody {
    pub(crate) message_id: String,
}

/// `GET /sessions` parameters.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListParams {
    pub(crate) limit: Option<u32>,
    pub(crate) cursor: Option<String>,
}

/// The default page size.
pub(crate) const DEFAULT_PAGE: u32 = 50;

/// A list cursor, opaque on the wire: the last summary's activity time and id.
pub(crate) fn encode_cursor(summary: &SessionSummary) -> String {
    URL_SAFE_NO_PAD.encode(format!(
        "{}|{}",
        summary.updated_at.timestamp_micros(),
        summary.id
    ))
}

pub(crate) fn decode_cursor(cursor: &str) -> Result<SessionCursor, ApiError> {
    let malformed = || ApiError::invalid("the cursor is malformed");
    let raw = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| malformed())?;
    let raw = String::from_utf8(raw).map_err(|_| malformed())?;
    let (micros, id) = raw.split_once('|').ok_or_else(malformed)?;
    let micros: i64 = micros.parse().map_err(|_| malformed())?;
    Ok(SessionCursor {
        updated_at: DateTime::from_timestamp_micros(micros).ok_or_else(malformed)?,
        id: id.to_owned(),
    })
}

#[derive(Serialize)]
pub(crate) struct SessionList {
    pub(crate) sessions: Vec<SessionSummaryBody>,
    /// Where the next page starts; `null` on the last page.
    pub(crate) next_cursor: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct SessionSummaryBody {
    id: String,
    title: Option<String>,
    turn_active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<SessionSummary> for SessionSummaryBody {
    fn from(summary: SessionSummary) -> Self {
        Self {
            id: summary.id,
            title: summary.title,
            turn_active: summary.turn_active,
            created_at: summary.created_at,
            updated_at: summary.updated_at,
        }
    }
}

/// `GET /sessions/{id}` parameters.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DetailParams {
    #[serde(default)]
    pub(crate) since: u32,
}

#[derive(Serialize)]
pub(crate) struct Gauge {
    tokens: Option<u64>,
    window: Option<u32>,
    /// Whether `tokens` is the provider's report or drawboy's estimate (`null` with no tokens).
    source: Option<UsageSource>,
}

impl From<ContextGauge> for Gauge {
    fn from(gauge: ContextGauge) -> Self {
        Self {
            tokens: gauge.occupancy.map(|occupancy| occupancy.tokens),
            window: gauge.window,
            source: gauge.occupancy.map(|occupancy| occupancy.source),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct SessionDetail {
    id: String,
    title: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    length: u32,
    since: u32,
    turn_active: bool,
    turn_message_id: Option<String>,
    last_message_id: Option<String>,
    model: Option<String>,
    messages: Vec<UiMessage>,
    context: Gauge,
}

impl From<SessionView> for SessionDetail {
    fn from(view: SessionView) -> Self {
        Self {
            id: view.id,
            title: view.title,
            created_at: view.created_at,
            updated_at: view.updated_at,
            length: view.length,
            since: view.since,
            turn_active: view.turn_active,
            turn_message_id: view.turn_message_id,
            last_message_id: view.last_message_id,
            model: view.model,
            messages: view.messages,
            context: view.context.into(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct CompactionBody {
    compacted: bool,
    mode: Option<CompactionMode>,
    memo: Option<String>,
    context: Gauge,
}

impl From<Compaction> for CompactionBody {
    fn from(compaction: Compaction) -> Self {
        Self {
            compacted: compaction.compacted,
            mode: compaction.mode,
            memo: compaction.memo,
            context: compaction.context.into(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct StatusBody {
    enabled: bool,
    models: Vec<ModelChoiceBody>,
    default_model: Option<String>,
    limits: LimitsBody,
}

/// One model users may choose.
#[derive(Serialize)]
struct ModelChoiceBody {
    id: String,
    label: String,
    provider: String,
    provider_label: String,
    model: String,
    vision: bool,
    context_window: u32,
}

/// What a client checks before sending, so a refusal it could foresee never happens.
#[derive(Serialize)]
struct LimitsBody {
    max_message_chars: usize,
    max_attachments: usize,
    max_attachment_bytes: usize,
    max_answer_bytes: usize,
}

impl StatusBody {
    pub(crate) fn new(status: Status, limits: &Limits) -> Self {
        Self {
            enabled: status.enabled,
            models: status
                .models
                .into_iter()
                .map(|choice| ModelChoiceBody {
                    id: choice.id,
                    label: choice.label,
                    provider: choice.provider,
                    provider_label: choice.provider_label,
                    model: choice.model,
                    vision: choice.vision,
                    context_window: choice.context_window,
                })
                .collect(),
            default_model: status.default_model,
            limits: LimitsBody {
                max_message_chars: limits.max_message_chars,
                max_attachments: limits.max_attachments,
                max_attachment_bytes: limits.max_attachment_bytes,
                max_answer_bytes: limits.max_answer_bytes,
            },
        }
    }
}

/// `GET /config` (and every configuration change's answer).
#[derive(Serialize)]
pub(crate) struct ConfigBody {
    kinds: Vec<ProviderKindBody>,
    enabled: bool,
    active: Option<String>,
    providers: Vec<ProviderConfigBody>,
    offered: Vec<OfferedBody>,
    /// Why the saved model's facts could not be measured (a save's answer only).
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_error: Option<String>,
}

impl ConfigBody {
    pub(crate) fn new(overview: ProviderOverview, probe_error: Option<String>) -> Self {
        Self {
            kinds: overview
                .kinds
                .into_iter()
                .map(|info| ProviderKindBody {
                    kind: info.kind.id(),
                    label: info.kind.label(),
                    default_model: info.default_model,
                    requires_api_key: info.kind.requires_api_key(),
                    requires_endpoint: info.kind.profile().requires_endpoint,
                    default_context_window: info.kind.profile().default_context_window,
                    local: info.local,
                    probes: info.probes,
                })
                .collect(),
            enabled: overview.enabled,
            active: overview.active,
            providers: overview
                .providers
                .into_iter()
                .map(|provider| ProviderConfigBody {
                    id: provider.id,
                    kind: provider.kind.id(),
                    label: provider.label,
                    model: provider.model,
                    base_url: provider.base_url,
                    context_window: provider.settings.context_window,
                    vision: provider.settings.vision,
                    reasoning_effort: provider.settings.reasoning_effort,
                    has_api_key: provider.has_api_key,
                    missing: provider.missing.map(Missing::code),
                    profile: provider.profile,
                })
                .collect(),
            offered: overview
                .offered
                .into_iter()
                .map(|offered| OfferedBody {
                    id: offered.id,
                    provider: offered.provider,
                    model: offered.model,
                    label: offered.label,
                    profile: offered.profile,
                })
                .collect(),
            probe_error,
        }
    }
}

/// One offered model, resolved on its provider's configuration.
#[derive(Serialize)]
struct OfferedBody {
    id: String,
    provider: String,
    model: String,
    label: String,
    profile: ModelProfile,
}

/// A kind of provider this server speaks.
#[derive(Serialize)]
struct ProviderKindBody {
    kind: &'static str,
    label: &'static str,
    default_model: String,
    requires_api_key: bool,
    /// The provider has no endpoint of its own: a configuration names one.
    requires_endpoint: bool,
    default_context_window: u32,
    /// Models are listed from the operator's own server.
    local: bool,
    /// Saving measures the model's facts at the provider.
    probes: bool,
}

/// One provider an operator set up.
#[derive(Serialize)]
struct ProviderConfigBody {
    id: String,
    kind: &'static str,
    label: String,
    model: String,
    base_url: String,
    context_window: Option<u32>,
    vision: bool,
    reasoning_effort: Option<ReasoningEffort>,
    /// The key itself never leaves the server.
    has_api_key: bool,
    /// What the configuration still lacks before it can run (`api_key`, `endpoint`, `model`);
    /// `null` when it can.
    missing: Option<&'static str>,
    /// What the configuration resolves to.
    profile: ModelProfile,
}

/// One provider's configuration, whole: saved (`PUT /config/providers/{id}`) or tried
/// (`POST /config/test`, `POST /config/resolve`, `POST /config/models`). `api_key`: absent = the
/// stored key (for the stored endpoint only), `""` = none, anything else = that key.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderBody {
    /// The stored provider a trial is of, whose key it may use. A save names its provider in its
    /// address.
    pub(crate) id: Option<String>,
    kind: String,
    #[serde(default)]
    label: String,
    api_key: Option<String>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    base_url: String,
    context_window: Option<u32>,
    #[serde(default)]
    vision: bool,
    reasoning_effort: Option<ReasoningEffort>,
}

impl ProviderBody {
    pub(crate) fn draft(self) -> Result<ProviderDraft, ApiError> {
        let mut draft = ProviderDraft::new(provider_kind(&self.kind)?);
        draft.label = self.label;
        draft.api_key = self.api_key.map(ApiKey::from);
        draft.model = self.model;
        draft.base_url = self.base_url;
        draft.context_window = self.context_window;
        draft.vision = self.vision;
        draft.reasoning_effort = self.reasoning_effort;
        Ok(draft)
    }
}

/// A provider's kind from the wire.
fn provider_kind(id: &str) -> Result<ProviderKind, ApiError> {
    ProviderKind::from_id(id).ok_or_else(|| {
        let known: Vec<&str> = ProviderKind::ALL.iter().map(|kind| kind.id()).collect();
        ApiError::invalid(format!(
            "unknown kind of provider '{id}' (expected one of: {})",
            known.join(", ")
        ))
    })
}

/// `PUT /config/offered`: the whole list, in order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OfferBody {
    models: Vec<OfferEntryBody>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfferEntryBody {
    provider: String,
    model: String,
    #[serde(default)]
    label: String,
}

impl OfferBody {
    pub(crate) fn drafts(self) -> Vec<OfferDraft> {
        self.models
            .into_iter()
            .map(|entry| {
                let mut offer = OfferDraft::new(entry.provider, entry.model);
                offer.label = entry.label;
                offer
            })
            .collect()
    }
}

/// `PUT /config/state`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StateBody {
    pub(crate) enabled: Option<bool>,
    pub(crate) active: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct TestBody {
    ok: bool,
    latency_ms: Option<u64>,
    error: Option<String>,
}

impl From<ConnectionTest> for TestBody {
    fn from(test: ConnectionTest) -> Self {
        Self {
            ok: test.ok,
            latency_ms: test.latency_ms,
            error: test.error,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct ResolvedBody {
    pub(crate) model: String,
    pub(crate) profile: ModelProfile,
}

/// A model listing — or, when there is none, why (a result, not an HTTP error: the settings form
/// degrades to a free-text model field).
#[derive(Serialize)]
pub(crate) struct ModelsBody {
    pub(crate) models: Option<Vec<ModelOption>>,
    pub(crate) source: Option<&'static str>,
    pub(crate) error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct MemoryBody {
    id: String,
    scope: MemoryScope,
    scope_key: Option<String>,
    kind: MemoryKind,
    content: String,
    source_session: Option<String>,
    disabled: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<MemoryRecord> for MemoryBody {
    fn from(record: MemoryRecord) -> Self {
        Self {
            id: record.id,
            scope: record.scope,
            scope_key: record.scope_key,
            kind: record.kind,
            content: record.content,
            source_session: record.source_session,
            disabled: record.disabled,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct MemoryList {
    pub(crate) memories: Vec<MemoryBody>,
}

/// `GET /memories` parameters.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryParams {
    pub(crate) scope: Option<MemoryScope>,
    pub(crate) scope_key: Option<String>,
}

/// `POST /memories`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewMemoryBody {
    pub(crate) scope: MemoryScope,
    pub(crate) scope_key: Option<String>,
    pub(crate) kind: MemoryKind,
    pub(crate) content: String,
}

/// `PUT /memories/{id}`: the mutable fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryEditBody {
    pub(crate) kind: MemoryKind,
    pub(crate) content: String,
    #[serde(default)]
    pub(crate) disabled: bool,
}
