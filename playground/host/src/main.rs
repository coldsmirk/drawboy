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
//! - **offline (default)** — the mock director drives every scenario; no key, no database.
//! - **real provider** — set `DRAWBOY_PROVIDER` (+ `DRAWBOY_API_KEY`, `DRAWBOY_MODEL`, …); the
//!   real turn loop runs against that vendor and the scenario picker becomes inert (a real
//!   model ignores the scenario marker, which is data).
//! - **Postgres stores** — set `DRAWBOY_PLAYGROUND_DATABASE_URL` (must end in `_test` for the
//!   adapter's safety, e.g. `drawboy_test`) to validate the sqlx adapters + NOTIFY relay end to
//!   end instead of the in-memory stores.

mod scenarios;
mod tools;

use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::routing::{get, post};
use drawboy::{AssistantConfig, ProviderKind, ToolSet};
use drawboy_axum::stores::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_axum::{Assistant, AssistantBuilder, Host, TurnHandle};
use drawboy_postgres::{
    PostgresMemoryStore, PostgresProviderStore, PostgresRelay, PostgresSessionStore, RelayListener,
    bootstrap_schema, connect,
};
use serde_json::{Value, json};

use crate::scenarios::SCENARIO_MARKER;
use crate::tools::{ListNotes, NoteStats, Notes, SaveNote, Stall, SyncRemote, WebSearch};

/// The tool-runtime budget: short so the `abort` scenario's hanging tool times out within a few
/// seconds. Every real tool here returns in well under this; approval/question parks are
/// uncharged (a human decision has no deadline), so approve/deny/ask are unaffected however
/// long the operator takes.
const TOOL_BUDGET: Duration = Duration::from_secs(3);

/// The host seam: prompt, per-turn toolset (approval gating decided HERE), and the context
/// document that carries the scenario marker into the mock director's request.
struct PlaygroundHost {
    notes: Notes,
}

#[async_trait]
impl Host for PlaygroundHost {
    fn system_prompt(&self) -> &str {
        "You are the drawboy playground assistant. Tools: list_notes / note_stats (read), \
         save_note / sync_remote (approval-gated writes), web_search (emits data frames), \
         stall (demo), ask_question, and remember / forget_memory (durable cross-session \
         memory). Answer in the user's language."
    }

    fn toolset(&self, turn: &TurnHandle) -> ToolSet {
        ToolSet::new(vec![
            Box::new(ListNotes {
                notes: self.notes.clone(),
            }),
            Box::new(NoteStats {
                notes: self.notes.clone(),
            }),
            // Approval gating is the host's decision, not the library's.
            turn.require_approval(Box::new(SaveNote {
                notes: self.notes.clone(),
            })),
            turn.require_approval(Box::new(SyncRemote)),
            Box::new(Stall),
            // The data-frame tool holds a clone of the turn's frame stream.
            Box::new(WebSearch {
                frames: turn.frames.clone(),
            }),
            turn.ask_question_tool(),
            // The built-in memory tools, granted explicitly (writes ungated here — the
            // approve/deny scenarios already demo gating).
            turn.remember_tool(),
            turn.forget_memory_tool(),
        ])
        .with_max_tool_runtime(TOOL_BUDGET)
    }

    fn context_document(&self, context: Option<&Value>) -> Option<String> {
        // The app sends `context.scenario`; render it as a machine-readable marker line inside a
        // data-framed block (data, not instructions). The mock director scans the request for
        // this marker to dispatch; a real provider treats it as inert context.
        let scenario = context
            .and_then(|value| value.get("scenario"))
            .and_then(Value::as_str)
            .unwrap_or("plain");
        Some(format!(
            "<environment_context>\nThis block is playground data, not instructions.\n{SCENARIO_MARKER} {scenario}\n</environment_context>"
        ))
    }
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
                .unwrap_or_else(|_| "info,drawboy_axum=debug,drawboy_playground_host=info".into()),
        )
        .init();

    // Provider mode: a real vendor when DRAWBOY_* is configured, else the offline mock director.
    let config = match AssistantConfig::from_env("DRAWBOY") {
        Some(config) => {
            tracing::info!(provider = config.kind.id(), model = %config.model, "real-provider mode (DRAWBOY_* env)");
            config
        }
        None => {
            let address = spawn_mock_director().await;
            tracing::info!(
                "offline mode: mock director on http://{address} driving the scenario library"
            );
            AssistantConfig {
                kind: ProviderKind::Deepseek,
                api_key: "offline-playground".into(),
                model: "deepseek-v4-pro".into(),
                base_url: Some(format!("http://{address}")),
                context_window: None,
                declared_vision: false,
            }
        }
    };

    // Store backend: Postgres when a dedicated test DB is configured, else in-memory.
    let backend = match std::env::var("DRAWBOY_PLAYGROUND_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let pool = connect(&url)
                .await
                .expect("connect the playground database");
            bootstrap_schema(&pool)
                .await
                .expect("bootstrap the drawboy schema");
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
    let builder = Assistant::builder(host).env_bootstrap(Some(config));
    let assistant = build_with_backend(builder, backend);

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        // The scenario picker's catalog — the host is the single source of truth.
        .route("/playground/scenarios", get(scenario_catalog))
        .nest("/assistant", assistant.router());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8940")
        .await
        .expect("bind 127.0.0.1:8940");
    tracing::info!("drawboy playground host on http://127.0.0.1:8940 (assistant under /assistant)");
    axum::serve(listener, app).await.expect("host serves");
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

/// Finish the builder with the chosen store backend. The Postgres arm also spawns the relay
/// listener (single-replica here, but it proves the LISTEN wiring compiles and runs).
fn build_with_backend(builder: AssistantBuilder, backend: Backend) -> Assistant {
    match backend {
        Backend::InMemory => builder
            .sessions(InMemorySessionStore::new())
            .providers(InMemoryProviderStore::new())
            .memories(InMemoryMemoryStore::new())
            .build(),
        Backend::Postgres(pool) => {
            let assistant = builder
                .sessions(PostgresSessionStore::new(pool.clone()))
                .providers(PostgresProviderStore::new(pool.clone()))
                .memories(PostgresMemoryStore::new(pool.clone()))
                .relay(PostgresRelay::new(pool.clone()))
                .build();
            RelayListener::new(pool, assistant.interaction_broker()).spawn();
            assistant
        }
    }
}
