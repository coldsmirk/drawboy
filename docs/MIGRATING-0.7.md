# Moving a host from 0.6 to 0.7

0.7 is one breaking release: protocol 5, and the surface a host touches. Move the server and the page
together — a 0.6 page does not read protocol 5. This page lists each thing that went and what stands
in its place: first the host's Rust, then its page.

## The database

`drawboy_postgres::migrate` brings a 0.6 database up to date as it boots, keeping everything in it:

- a stored provider takes its kind for its id, so the active one, the offered models and every
  conversation's own model go on being found;
- a `platform` memory is a `global` one, and the policy's `platform_cap` its `global_cap`;
- conversations read as before, but for what 0.5 and 0.6 recorded of a card (`asked`, `words`): the
  call and its outcome stand, the user's words beside a denial are no longer shown.

Stop the 0.6 replicas first: the migrated schema is not theirs. A turn waiting on a card ends with them.

## The host, in Rust

### `Host`: one hook

`Host` has one method to implement. What seven hooks answered goes into the `TurnSetup` it returns, and
`Host` is an `#[async_trait]` now (`drawboy::async_trait`).

```rust
// 0.6
impl Host for MyHost {
    fn system_prompt(&self) -> &str { PROMPT }
    fn tools(&self, turn: &TurnContext, memory: &MemoryTools) -> ToolSet {
        ToolSet::new().tool(Search).tool_requiring_approval(Rename).tool(memory.remember())
    }
    fn context_document(&self, turn: &TurnContext) -> Option<String> { page_of(turn) }
    fn turn_policy(&self) -> TurnPolicy { policy() }
}

// 0.7
#[async_trait]
impl Host for MyHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        let person = self.people.read(turn.principal()).await?;     // a failure: 503 host_unavailable
        if person.used >= person.quota {
            return Err(HostRefusal::too_many_requests("quota_spent", "Today's quota is used up."));
        }
        let mut tools = ToolSet::new().tool(Search).tool(Rename);   // Rename changes something: it asks
        if let Some(memory) = turn.memory_tools() {
            tools = tools.tool(memory.remember());
        }
        let setup = TurnSetup::new(PROMPT).tools(tools).turn_policy(policy());
        Ok(match page_of(turn) {
            Some(page) => setup.context_document(page),
            None => setup,
        })
    }
}
```

| 0.6 | 0.7 |
| --- | --- |
| `Host::system_prompt` | `TurnSetup::new(prompt)` |
| `Host::tools(turn, memory)` | `TurnSetup::tools(set)`; the memory tools are `turn.memory_tools()`, `None` where no memory is kept |
| `Host::context_document` | `TurnSetup::context_document(text)` |
| `Host::turn_policy` | `TurnSetup::turn_policy(policy)` |
| `Host::summary_directives` | `TurnSetup::summary_directives(directives)` |
| `Host::memory_scope_key`, `Host::validate_scope_key` | `MemoryScopes::scope_of`, `MemoryScopes::check_scope`, which answer a `HostRefusal`, given to `AssistantBuilder::memory_scopes` |
| `Host::lexicon`, `Lexicon`, `FailureMessages` | nothing: the server answers codes, and the page says them. Phrases of your own go to the page's locale |
| a quota or a permission checked in the middleware, or not at all | a `HostRefusal` from `prepare`: `invalid`, `forbidden`, `conflict`, `too_many_requests`, with your code and your words, and `.retry_after(…)` |

`prepare` is asked of a manual compaction too, whose `turn.message()` is `None`. `Assistant::compact`
takes a `CompactRequest` for it, which holds the client's context and the `HostContext`;
`Assistant::session` no longer takes one. A `ChatRequest` is made by `ChatRequest::new(message)` and
its fields set.

### `Assistant::builder`

```rust
// 0.6
Assistant::builder(MyHost)
    .sessions(sessions).providers(providers).memories(memories)
    .env_bootstrap(AssistantConfig::from_env("MYAPP_ASSISTANT"))
    .build()

// 0.7: an operator manages the models
Assistant::builder(
    MyHost,
    sessions,
    Models::managed(providers).seeded_by(ModelConfig::from_env("MYAPP_ASSISTANT")),
)
.memory(memories)
.build()

// 0.7: the model is named in code — no provider store, no settings page
Assistant::builder(
    MyHost,
    sessions,
    ModelConfig::new(ProviderKind::Anthropic, key, "claude-opus-5-6"),
)
.build()
```

| 0.6 | 0.7 |
| --- | --- |
| `.sessions(store)` | the second argument of `builder` |
| `.providers(store)`, `.env_bootstrap(config)` | the third: `Models::managed(store)`, `.seeded_by(config)` |
| `.memories(store)`, which every host had to give | `.memory(store)`; without it the assistant keeps no memory |
| `.http_client(client)` | `Assistant::builder_with_http_client(host, sessions, models, client)` |
| `AssistantConfig::resolve(kind, key, model, base_url, settings)` and its fields | `ModelConfig::new(kind, key, model).with_base_url(url).with_settings(settings)`; read it by its getters (`config.model()`) |
| `assistant.providers()`, `assistant.memory()` | the same, as an `Option` |

The admin router mounts the providers' routes only where an operator manages them, and memory's only
where memory is kept.

### Tools

`call` returns `Result<ToolOutput, ToolError>`; `ToolOutput` and `ToolError` are made from what was returned
before, so most tools need `.into()` and no more.

| 0.6 | 0.7 |
| --- | --- |
| `Ok(json!({ … }))` | `Ok(json!({ … }).into())` |
| `Ok(json!({ "error": … }))`, which counted as a failure | `Err(ToolError::failed(…))`. A value may hold a member named `error` now, and is no failure |
| a remote change that timed out, told as a failure | `Err(ToolError::unknown(…))`: it may have taken effect |
| a `summary` cut from the output | `ToolOutput::new(value).display(shown)`, or `ToolError::….display(shown)`, where the view needs something else; without it the view is given the output itself, clipped |
| `prepare_arguments`, `check_arguments` | `prepare_input`, `check_input` (an error is a `ToolError`) |
| `ToolSet::tool_requiring_approval`, `ToolGroup::tool_requiring_approval` | `.tool(…)`: a call of a `Mutating` tool asks. A tool that asked without changing anything, or changed something without asking, is named in the set's policy (below) |
| a panic for a name taken twice or a schema that does not compile | the turn is refused `500 invalid_tools`; `ToolSet::check()` says so earlier |
| `clip_summary`, `SUMMARY_BUDGET` | nothing: the bound of what a view is given is the view's |

> [!IMPORTANT]
> The default changed. In 0.6 a tool asked only where the host said so; in 0.7 every call of a tool that
> changes state asks, unless the set's policy says it need not — the built-in `remember` and
> `forget_memory` among them.

```rust
ToolSet::new().tool(Rename).tool(SaveDraft).approval(|call| match call.name() {
    "save_draft" | Remember::NAME => Approval::NotRequired,
    _ => Approval::by_effect(call),
})
```

Questions and their options have ids, and an answer names them: `Question::new("folder", "Which
folder?").option(QuestionOption::new("Work").with_id("work"))`. `ToolContext::ask` answers one `Answer` a
question, in order, already judged: `answer.selected` holds the ids of options, `answer.text` what the
user typed.

### Providers and memory, from host code

| 0.6 | 0.7 |
| --- | --- |
| `providers().save(ProviderDraft { kind, … })` | `providers().save(id, ProviderDraft { kind, label, … })` |
| `providers().set_state(enabled, Some(kind))`, `delete(kind)` | the same, by the provider's id |
| `providers().test(&draft)`, `resolve(&draft)`, `models(&draft)` | `test(stored_id, &draft)`, …: `Some(id)` where the draft is of a stored provider, whose key it may use |
| `OfferDraft { kind, … }` | `OfferDraft { provider, … }`, the provider's id |
| `ProviderOverview::{providers, configs}` | `ProviderOverview::{kinds, providers}` |
| `MemoryScope::Platform`, `MemorySettings::platform_cap` | `MemoryScope::Global`, `MemorySettings::global_cap` |

### A store of your own

The conformance suite (`drawboy_host::conformance`) tells the rest; what it holds that 0.6's did not:

- `SessionStore::park` takes the whole `Interaction`; `SessionMeta::parked` gives it back.
- `SessionStore::release` removes a session in which nothing was ever recorded.
- A session's `title` is an `Option`.
- `ProviderConfig` (0.6: `ProviderRecord`) is kept by `id`, with a `kind` and a `label`; a `put` of another
  kind answers `PutOutcome::Moved` and writes nothing.
- A memory's scope is `global` or `scoped`.

### A client of your own

[PROTOCOL.md](PROTOCOL.md) is the contract. What changed on the wire is in its §9; the admin routes that
moved are `PUT /config` → `PUT /config/providers/{id}`, and `GET /config`, whose `providers` are the
operator's and whose `kinds` are what the server speaks.
