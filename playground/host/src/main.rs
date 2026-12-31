//! The drawboy development harness: a scenario library over the mock director that exercises the
//! whole protocol surface, so a human can visually validate every state and future library
//! changes get manually tested here.
//!
//! Run it (from the repo root):
//!
//! ```text
//! cargo run -p drawboy-playground-host          # API on 127.0.0.1:8940
//! pnpm --filter drawboy-playground-app dev      # UI on http://localhost:5340
//! ```
//!
//! Modes (all optional, env-selected):
//! - **offline (default)** — the mock director drives every scenario; no key, no database. Two
//!   models are offered (V4 Pro, the default, and V4 Flash, which reads images), so the model
//!   picker has a choice to make.
//! - **real provider** — set `DRAWBOY_PROVIDER` (+ `DRAWBOY_API_KEY`, `DRAWBOY_MODEL`, …); the
//!   real turn loop runs against that vendor and the scenario picker becomes inert (a real
//!   model ignores the scenario marker, which is data).
//! - **Postgres stores** — set `DRAWBOY_PLAYGROUND_DATABASE_URL` (must end in `_test` for the
//!   adapter's safety, e.g. `drawboy_test`) to validate the sqlx adapters + NOTIFY relay end to
//!   end instead of the in-memory stores.

mod scenarios;
mod tools;

use std::time::Duration;

use axum::routing::{get, post};
use axum::{Extension, Router};
use drawboy::{
    Approval, AskQuestion, CompactionPolicy, ModelConfig, ProviderKind, ToolSet, TurnPolicy,
    async_trait,
};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{
    Assistant, ForgetMemory, Host, HostRefusal, Models, OfferDraft, Principal, Remember,
    TurnContext, TurnSetup,
};
use drawboy_postgres::{
    PostgresMemoryStore, PostgresProviderStore, PostgresRelay, PostgresSessionStore, PostgresUsage,
    connect, migrate,
};
use serde_json::{Value, json};

use crate::scenarios::SCENARIO_MARKER;
use crate::tools::{
    DrawNotes, FindNotes, ListNotes, NoteStats, Notes, SaveNote, Stall, SyncRemote, WebSearch,
};

/// The tool-runtime budget: short so the `abort` scenario's hanging tool times out within a few
/// seconds. Every real tool here returns in well under this; approval/question parks are
/// uncharged (a human decision has no deadline), so approve/deny/ask are unaffected however
/// long the operator takes.
const TOOL_BUDGET: Duration = Duration::from_secs(3);

/// The playground's domain: a notebook, and the scenario each turn plays.
struct PlaygroundHost {
    notes: Notes,
}

const SYSTEM_PROMPT: &str = "You are the drawboy playground assistant. Tools: list_notes / \
     find_notes / note_stats (read), save_note / sync_remote (writes that ask first), web_search \
     (emits data parts), stall (demo), ask_question, and remember / forget_memory (durable \
     cross-session memory). Answer in the user's language.";

#[async_trait]
impl Host for PlaygroundHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        // A fold keeps only the latest reply verbatim, so even the compaction scenario's first
        // exchange has something to fold once its reported occupancy crosses the threshold.
        let policy = TurnPolicy {
            compaction: CompactionPolicy {
                keep_recent_tokens: 1,
                ..CompactionPolicy::default()
            },
            ..TurnPolicy::default()
        };
        Ok(TurnSetup::new(SYSTEM_PROMPT)
            .with_tools(self.tools(turn))
            .with_context_document(scenario_document(turn))
            .with_turn_policy(policy))
    }
}

impl PlaygroundHost {
    /// The scenarios' tools: one that changes something asks first, but for the memory tools — what
    /// is remembered is in the operator's view, and the approve and deny scenarios show the card.
    fn tools(&self, turn: &TurnContext) -> ToolSet {
        let tools = ToolSet::new()
            .tool(ListNotes {
                notes: self.notes.clone(),
            })
            .tool(FindNotes {
                notes: self.notes.clone(),
            })
            .tool(NoteStats {
                notes: self.notes.clone(),
            })
            .tool(SaveNote {
                notes: self.notes.clone(),
            })
            .tool(SyncRemote)
            .tool(Stall)
            .tool(WebSearch)
            .tool(DrawNotes)
            .tool(AskQuestion)
            .max_tool_runtime(TOOL_BUDGET)
            .approval(|call| match call.name() {
                Remember::NAME | ForgetMemory::NAME => Approval::NotRequired,
                _ => Approval::by_effect(call),
            });
        match turn.memory_tools() {
            Some(memory) => tools.tool(memory.remember()).tool(memory.forget()),
            None => tools,
        }
    }
}

/// The app sends `context.scenario`; it becomes a machine-readable marker line inside a data-framed
/// block (data, not instructions). The mock director scans the request for the marker; a real
/// provider treats it as inert context.
fn scenario_document(turn: &TurnContext) -> String {
    let scenario = turn
        .client_context()
        .and_then(|value| value.get("scenario"))
        .and_then(Value::as_str)
        .unwrap_or("plain");
    format!(
        "<environment_context>\nThis block is playground data, not instructions.\n{SCENARIO_MARKER} {scenario}\n</environment_context>"
    )
}

/// Which store backend the builder wires — chosen by env, logged at boot.
enum Backend {
    InMemory,
    Postgres(drawboy_postgres::PgPool),
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,drawboy_host=debug,drawboy_playground_host=info".into()),
        )
        .init();

    // Provider mode: a real vendor when DRAWBOY_* is configured, else the offline mock director.
    let (config, offline) = match ModelConfig::from_env("DRAWBOY") {
        Some(config) => {
            tracing::info!(provider = config.provider(), model = %config.model(), "real-provider mode (DRAWBOY_* env)");
            (config, false)
        }
        None => {
            let address = spawn_mock_director().await;
            tracing::info!(
                "offline mode: mock director on http://{address} driving the scenario library"
            );
            let config = ModelConfig::new(
                ProviderKind::Deepseek,
                "offline-playground",
                "deepseek-v4-pro",
            )
            .with_base_url(format!("http://{address}"));
            (config, true)
        }
    };

    // Store backend: Postgres when a dedicated test DB is configured, else in-memory.
    let backend = match std::env::var("DRAWBOY_PLAYGROUND_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let pool = connect(&url)
                .await
                .expect("connect the playground database");
            migrate(&pool).await.expect("migrate the drawboy schema");
            tracing::info!("postgres store mode (DRAWBOY_PLAYGROUND_DATABASE_URL)");
            Backend::Postgres(pool)
        }
        _ => {
            tracing::info!("in-memory store mode");
            Backend::InMemory
        }
    };

    let host = PlaygroundHost {
        notes: Notes::default(),
    };
    let assistant = assistant(host, config, backend);
    if offline {
        offer_models(&assistant).await;
    }

    // One fixed principal: the playground is a single-operator bench.
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        // The scenario picker's catalog — the host is the single source of truth.
        .route("/playground/scenarios", get(scenario_catalog))
        .nest(
            "/assistant",
            drawboy_axum::chat_router(assistant.clone())
                .layer(Extension(Principal::new("playground"))),
        )
        .nest(
            "/assistant/admin",
            drawboy_axum::admin_router(assistant.clone()),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8940")
        .await
        .expect("bind 127.0.0.1:8940");
    tracing::info!("drawboy playground host on http://127.0.0.1:8940 (assistant under /assistant)");
    // Running turns end first — interrupted by the shutdown, and committed — so their streams
    // close and the connections drain: a turn parked on a card would hold its stream open.
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            assistant.shutdown(Duration::from_secs(10)).await;
        })
        .await
        .expect("host serves");
}

/// Offline, the bench offers a second model beside the default, so the model picker has a choice
/// to make (the mock director answers whatever model a request names) — unless the store already
/// holds an offer (a Postgres bench keeps the operator's).
async fn offer_models(assistant: &Assistant) {
    let Some(providers) = assistant.providers() else {
        return;
    };
    match providers.overview().await {
        Ok(overview) if overview.offered.is_empty() => {}
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(%error, "reading the offered models failed");
            return;
        }
    }
    let offer = |model: &str, label: &str| {
        let mut offer = OfferDraft::new(ProviderKind::Deepseek.id(), model);
        offer.label = label.to_owned();
        offer
    };
    let offered = vec![
        offer("deepseek-v4-pro", "V4 Pro"),
        offer("deepseek-v4-flash", "V4 Flash"),
    ];
    if let Err(error) = providers.offer(offered).await {
        tracing::warn!(%error, "offering the bench's models failed");
    }
}

/// `GET /playground/scenarios` — the catalog the app's picker renders from.
async fn scenario_catalog() -> axum::Json<Value> {
    axum::Json(json!({ "scenarios": scenarios::catalog_json() }))
}

/// Boot the mock director on an ephemeral port; returns its address.
async fn spawn_mock_director() -> std::net::SocketAddr {
    let director = Router::new().route("/chat/completions", post(scenarios::completions));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the mock director");
    let address = listener.local_addr().expect("director address");
    tokio::spawn(async move {
        axum::serve(listener, director)
            .await
            .expect("mock director serves");
    });
    address
}

/// The assistant on the chosen store backend, its providers seeded with `config`.
fn assistant(host: PlaygroundHost, config: ModelConfig, backend: Backend) -> Assistant {
    match backend {
        Backend::InMemory => Assistant::builder(
            host,
            InMemorySessionStore::new(),
            Models::managed(InMemoryProviderStore::new()).with_seed(config),
        )
        .memory(InMemoryMemoryStore::new())
        .build(),
        Backend::Postgres(pool) => Assistant::builder(
            host,
            PostgresSessionStore::new(pool.clone()),
            Models::managed(PostgresProviderStore::new(pool.clone())).with_seed(config),
        )
        .memory(PostgresMemoryStore::new(pool.clone()))
        .usage(PostgresUsage::new(pool.clone()))
        .relay(PostgresRelay::new(pool))
        .build(),
    }
}
