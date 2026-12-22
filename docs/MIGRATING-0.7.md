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
        let setup = TurnSetup::new(PROMPT).with_tools(tools).with_turn_policy(policy());
        Ok(match page_of(turn) {
            Some(page) => setup.with_context_document(page),
            None => setup,
        })
    }
}
```

| 0.6 | 0.7 |
| --- | --- |
| `Host::system_prompt` | `TurnSetup::new(prompt)` |
| `Host::tools(turn, memory)` | `TurnSetup::with_tools(set)`; the memory tools are `turn.memory_tools()`, `None` where no memory is kept |
| `Host::context_document` | `TurnSetup::with_context_document(text)` |
| `Host::turn_policy` | `TurnSetup::with_turn_policy(policy)` |
| `Host::summary_directives` | `TurnSetup::with_summary_directives(directives)` |
| `Host::memory_scope_key`, `Host::validate_scope_key` | `MemoryScopes::scope_of`, `MemoryScopes::check_scope`, which answer a `HostRefusal`, given with the store: `AssistantBuilder::scoped_memory(store, scopes)` |
| `Host::lexicon`, `Lexicon`, `FailureMessages` | nothing: the server answers codes, and the page says them. Phrases of your own go to the page's locale |
| a quota or a permission checked in the middleware, or not at all | a `HostRefusal` from `prepare`: `invalid`, `forbidden`, `conflict`, `too_many_requests`, with your code and your words, and `.with_retry_after(…)`; where you failed to decide and have no error to convert with `?`, `unavailable("…")` |

`prepare` is asked of a manual compaction too, whose `turn.message()` is `None`. `Assistant::compact`
takes a `CompactRequest` for it, which holds the client's context and the `HostContext`;
`Assistant::session` no longer takes one.

`Host::observe` is as it was, and what it is shown are the frames of protocol 5:

| 0.6 | 0.7 |
| --- | --- |
| `ToolInputStart`, `ToolInputDelta`, `ToolInputAvailable` with `id` | the same, with `tool_call_id` |
| `ToolOutputAvailable { id, name, summary }` | `{ tool_call_id, name, output, clipped }` |
| `ToolOutputError { id, name, summary }` | `{ tool_call_id, name, error, clipped }` |
| `ToolOutputUnknown { id, name, summary }` | `{ tool_call_id, name, error, clipped }`, the `error` an `Option`: there where the tool said so |
| `ToolOutputDenied { id, name, summary, words }` | `{ tool_call_id, name }`; the reason is in the `answer` of the `InteractionResolved` before it |
| `ToolOutputInterrupted { id, name, summary }` | `ToolNotExecuted { tool_call_id, name }` |
| `InteractionRequest { id, tool_call_id, kind, name, payload }` | `{ tool_call_id, name, interaction }` |
| `InteractionResolved { id, tool_call_id }` | `{ tool_call_id, interaction_id, answer }` |
| `Error { code, message }`, the code a `String` | the code a `TurnErrorCode` |

What a host fills in and hands over is made by a constructor, and its other fields set after:
`ChatRequest::new(message)`, `Attachment::new(media_type, data)`, `ProviderDraft::new(kind)`,
`OfferDraft::new(provider_id, model)`, `MemoryDraft::global(kind, content)` and
`MemoryDraft::scoped(key, kind, content)`.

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
    Models::managed(providers).with_seed(ModelConfig::from_env("MYAPP_ASSISTANT")),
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
| `.providers(store)`, `.env_bootstrap(config)` | the third: `Models::managed(store)`, `.with_seed(config)` |
| `.memories(store)`, which every host had to give | `.memory(store)`, or `.scoped_memory(store, scopes)` where the host keeps memory by scopes of its own; without either the assistant keeps none |
| `.http_client(client)` | `Assistant::builder_with_http_client(host, sessions, models, client)` |
| `AssistantConfig::resolve(kind, key, model, base_url, settings)` and its fields | `ModelConfig::new(kind, key, model).with_base_url(url).with_settings(settings)`; read it by its getters (`config.model()`). `.with_provider(id, label)` names the provider, and answers an `InvalidId` where the id is empty or holds a `/` |
| an API key as a `String` | `ApiKey`, made from a text by `.into()` and read by `.expose()`; its `Debug` never prints it. `ProviderKind::missing`, `probe_model`, `list_chat_models` and `list_ollama_models` take one |
| `assistant.providers()`, `assistant.memory()` | the same, as an `Option` |

`build()` needs no runtime around it: the relay is listened to from the first turn on.

The admin router mounts the providers' routes only where an operator manages them, and memory's only
where memory is kept.

### A `match` over what drawboy may add to

The sets that may gain a member are `#[non_exhaustive]` now, so that one can be added without a break. A
`match` that names every member fails with `E0004` until it has a last arm. They are:

- what a turn sends and shows: `Frame`, `FinishReason`, `AbortReason`, `TurnErrorCode`, `CommitFailure`,
  `FailureClass`, `CompactionMode`, `NoticeCode`, `UiMessage`, `UserPart`, `AssistantPart`, `ToolState`,
  `Interaction`;
- what a conversation is kept as: `Entry`, `UserContent`, `AssistantContent`, `RoundEnd`,
  `InterruptReason`;
- what an operator sets up: `ProviderKind`, `Missing`, `ModelSource`;
- why something was refused or failed: `HostRefusalKind`, `TurnRefusal`, `CompactError`, `AnswerError`,
  `SessionError`, `ProviderError`, `MemoryError`, `ManagementError`, `InteractionError`, `ToolSetError`,
  `StoreError`.

`ToolOutcome`, and what a store answers with (`ClaimOutcome`, `LeaseStatus`, `PutOutcome`, …), stay closed:
whoever reads one decides by each member.

The last arm does what is right of a member nobody has named yet, and never panics:

```rust
fn observe(&self, turn: &TurnContext, frame: &Frame) {
    match frame {
        Frame::ToolOutputError { name, .. } => self.metrics.failed(name),
        Frame::Finish { reason } => self.metrics.ended(match reason {
            FinishReason::Stop => "answered",
            FinishReason::Aborted => "stopped",
            _ => "other",                       // an end you do not know is an end all the same
        }),
        _ => {}                                 // a frame you do not know is passed over
    }
}
```

A code you do not know is said by its own text: `TurnErrorCode::message()`, `FailureClass::message()`,
`Missing::noun()`, or an error's `Display`.

### Tools

`call` returns `Result<ToolOutput, ToolError>`; `ToolOutput` and `ToolError` are made from what was returned
before, so most tools need `.into()` and no more.

| 0.6 | 0.7 |
| --- | --- |
| `Ok(json!({ … }))` | `Ok(json!({ … }).into())` |
| `Ok(json!({ "error": … }))`, which counted as a failure | `Err(ToolError::failed(…))`. A value may hold a member named `error` now, and is no failure |
| a remote change that timed out, told as a failure | `Err(ToolError::unknown(…))`: it may have taken effect |
| a `summary` cut from the output | `ToolOutput::new(value).with_display(shown)`, or `ToolError::….with_display(shown)`, where the view needs something else; without it the view is given the output itself. Either is cut where it is longer than `MAX_DISPLAY_BYTES` |
| `prepare_arguments`, `check_arguments` | `prepare_input`, `check_input` (an error is a `ToolError`) |
| `ToolSet::tool_requiring_approval`, `ToolGroup::tool_requiring_approval` | `.tool(…)`: a call of a `Mutating` tool asks. A tool that asked without changing anything, or changed something without asking, is named in the set's policy (below) |
| a panic for a name taken twice or a schema that does not compile | the turn is refused `500 invalid_tools`; `ToolSet::check()` says so earlier |
| `clip_summary`, `SUMMARY_BUDGET` | `MAX_DISPLAY_BYTES`, for a display that must reach the view whole. What the model reads is never cut by it: a tool that shortened its output for the view's sake need not |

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

Two of drawboy's own words to the model changed, which a prompt or a scripted model may name: beside a
denial the user's words are `reason`, where they were `user_said`; and a call whose end nobody saw reads
`{ "outcome": "unknown: it may have taken effect; verify the current state before calling again" }`, where
it was an `error`.

A tool can be called with no turn around it, by a test or by the rest of the host:
`tool.call(input, &ToolContext::detached("call-1"))`. So can `prepare` be asked, with a turn made by hand,
its answer read (`setup.tools()`, `setup.system_prompt()`, …), and its set asked which calls ask:

```rust
let turn = TurnContext::new(principal, "session-1")
    .with_memory_tools(MemoryTools::detached());        // where the assistant keeps memory
let setup = host.prepare(&turn).await?;
assert_eq!(setup.tools().approval_for("rename", &input), Some(Approval::Required));
assert_eq!(setup.tools().approval_for(Remember::NAME, &input), Some(Approval::Required));
```

A turn made without them has no memory tools, so a test of its set passes over the two in silence. Called,
a detached one fails: no memory is kept there.

Questions and their options have ids, and an answer names them: `Question::new("folder", "Which
folder?").option(QuestionOption::new("Work").with_id("work"))`, `.with_multi_select(true)` where
several may be chosen. `ToolContext::ask` answers one `Answer` a
question, in order, already judged: `answer.selected` holds the ids of options, `answer.text` what the
user typed.

### Providers and memory, from host code

| 0.6 | 0.7 |
| --- | --- |
| `providers().save(ProviderDraft { kind, … })` | `providers().save(id, draft)`: an id of your choosing, with the `kind` and a `label` in the draft |
| `providers().set_state(enabled, Some(kind))`, `delete(kind)` | the same, by the provider's id |
| `providers().test(&draft)`, `resolve(&draft)`, `models(&draft)` | `test(stored_id, &draft)`, …: `Some(id)` where the draft is of a stored provider, whose key it may use |
| `OfferDraft::kind` | `OfferDraft::provider`, the provider's id |
| `ProviderOverview::{providers, configs}`, `ProviderInfo` | `ProviderOverview::{kinds, providers}`, `ProviderKindInfo` |
| `MemoryScope::Platform`, `MemorySettings::platform_cap` | `MemoryScope::Global`, `MemorySettings::global_cap` |

### Cards and conversations, from host code

| 0.6 | 0.7 |
| --- | --- |
| `InteractionKind` | the variants of `Interaction` itself, with what each asks |
| `AnswerError::KindMismatch`, `Resolution::KindMismatch` | `AnswerError::Invalid(reason)`, `Resolution::Refused(InvalidAnswer)`: an answer is judged against its card, its kind among the rest |
| `derive_ui_messages(entries, first, folds, lexicon)` | without the lexicon: what it said is codes now |
| `ToolState::from_outcome(outcome)` | nothing: `derive_ui_messages` gives each call its state |

### A store of your own

The conformance suite (`drawboy_host::conformance`) tells the rest; what it holds that 0.6's did not:

- `SessionStore::park` takes the whole `Interaction`, in place of a `ParkedInteraction`;
  `SessionMeta::parked` gives it back.
- `SessionStore::release` removes a session in which nothing was ever recorded.
- A `RelayedAnswer`'s `answer` is carried by serde, whole: `serde_json::to_string(&answer.answer)` and
  `from_str` take the place of `InteractionAnswer::to_value` and `parse`.
- A session's `title` is an `Option`, as `derive_title` gives it.
- `ProviderConfig` (0.6: `ProviderRecord`) is kept by `id`, with a `kind` and a `label`; a `put` answers
  `PutOutcome::Saved` with the row boxed, and one of another kind `PutOutcome::Moved`, writing nothing.
- `ProviderConfig::api_key` and `KeyUpdate::Set` hold an `ApiKey`: write `key.expose()`, and read a row's
  text with `ApiKey::new(text)`.
- A memory's scope is `global` or `scoped`.

### A client of your own

[PROTOCOL.md](PROTOCOL.md) is the contract. What changed on the wire is in its §9; the admin routes that
moved are `PUT /config` → `PUT /config/providers/{id}`, and `GET /config`, whose `providers` are the
operator's and whose `kinds` are what the server speaks, each named by its `kind`.

## The page

### Installing

`mermaid`, and `remark-math`, `rehype-katex` and `katex`, are no longer installed by
`@coldsmirk/drawboy-react`. Install them where you import what they draw:

| you import | install |
| --- | --- |
| `@coldsmirk/drawboy-react/mantine/mermaid` | `mermaid` |
| `@coldsmirk/drawboy-react/math` | `remark-math`, `rehype-katex`, `katex` |

Mantine is optional too, for a page that takes the main entry alone.

| 0.6 imported from `@coldsmirk/drawboy-react` | 0.7 imports from |
| --- | --- |
| `AssistantPanel`, `Composer`, `CallLine`, `ToolJson`, … (every component drawn with Mantine) | `@coldsmirk/drawboy-react/mantine` |
| `…/mermaid`, `…/html` | `…/mantine/mermaid`, `…/mantine/html` |
| `…/styles.css` | `…/mantine/styles.css` |
| `AssistantProvider`, the hooks, `locales`, the types | `@coldsmirk/drawboy-react`, as before |

### The transport

A refusal is drawboy's, or your host's, where the response carries the header `x-drawboy-protocol`;
without it a `TransportError` has `code: null`, and its text is not shown. A transport that passes the
server's `Response` on needs nothing. **One that makes a `Response` of its own in drawboy's error shape
— for a sign-in that ended, say — must set the header**: `{ [PROTOCOL_HEADER]: String(PROTOCOL_VERSION) }`.

A refusal of your host's, its middleware's among them, needs **a code of its own, none of drawboy's**
([PROTOCOL.md](PROTOCOL.md) §7.1 lists them): the page says `unauthenticated` or `not_found` in drawboy's
words, and yours are never read. Under `sign_in_ended` or `no_such_ward` your `message` is shown as it
stands.

`TransportError.code` is `string | null`, and `retryAfter` (seconds) is new.

### The client

| gone | in its place |
| --- | --- |
| adapter `notify`, `state.notice`, `dismissNotice()`, `AssistantNotice` | `onError`, `state.error`, `clearError()`, `AssistantError` (`error` is now `cause`) |
| notice `compact_noop` | `compactSession()` resolves `"unchanged"` |
| adapter `sessionCache` | `onSessionChanged(id)`: refresh what you keep of that conversation. The client reads the server itself |
| `fillDraft(text)` | `setDraft(draft => ({ ...draft, text }))`, which keeps the images that wait there; `setDraft({ text, attachments: [] })` replaces the draft whole |
| `state.handedBack`, `takeHandedBack()` | `state.draft`: what comes back is in it already |
| `send()` that declined a waiting approval | `submitDraft()`. **`send()` never answers a card**: a host that relied on it writes the draft and submits it |
| `send()` resolving `"completed"`, `"rolled_back"`, `"answered"` | `"sent"`, `"queued"`, `"failed"`, `"refused"`, known as the message lands. For the turn's end, watch `state.status` |
| `answerInteraction(answer)` | `answerInteraction(id, answer)`, resolving `"landed"`, `"stale"` or `"failed"` |
| `askAgain(context)`, `compactSession()` | both take `{ context, model }` |
| `openSession()` resolving nothing, `deleteSession()` a boolean | each resolves what it came to: `"opened"`, `"superseded"`, …; `"deleted"`, `"busy"`, `"failed"` |
| a check of your own of the limits before a send | `draftObstacle(state)`, a `code` with its figures or `null`: `submitDraft()` and `askAgain()` hold to it, and `obstacleWords` of `@coldsmirk/drawboy-react` says it |
| `answersApproval(state)` | `waitingApproval(state)`: the approval itself, or `null` |
| `ToolResult`, given to `onToolResult` | the call's own part, a `ToolPart` |
| types `SendResolution`, `AssistantNoticeCode` | `SendOutcome`, `AssistantErrorCode` |
| type `InteractionKind` | `Interaction["kind"]` |
| `RetryState` (`maxAttempts`, `delayMs`) | `Retry`, as the wire has it (`max_attempts`, `delay_ms`) |

### The parts of a message

| gone | in its place |
| --- | --- |
| `summary`, a text to parse | `output` or `error`, values, on the state that has them; `clipped: true` where one was cut to fit |
| `asked` | `interactions`: every card the call showed, each with its `answer` |
| `words` | the denied approval's `answer.reason` (or `denialReason(call)`) |
| state `interrupted` | `not_executed` |
| `state.pendingInteraction` with `id`, `toolCallId`, `kind`, `payload` | `tool_call_id`, `name` and the `interaction`: `{ id, kind: "approval", input }` or `{ id, kind: "question", questions }` |
| a question's answer by its text and its options' labels | by ids: `{ question_id, selected: [option ids], text? }` |
| `SessionSummary.title: string` | `string \| null` for a conversation whose first message gave it none |

A list that was cut no longer tells its length. 0.6 ended one with `…[+41 of 43 items]`; now the view holds
its head, whole items and nothing else, beside `clipped: true`. A line that counted them from there and
said "43 found" would say "12 found". What a line counts, its tool gives in a `display`:
`ToolOutput::new(json!({ "rows": rows })).with_display(json!({ "total": total, "rows": rows }))`, whose
short members stay whole however long the list beside them.

A part is narrowed by its `state`: `call.state === "output_available" ? call.output : …`.

### The faces of tools

| gone | in its place |
| --- | --- |
| `label: input => …` | `label: call => …` |
| `subject: ({ input }) => …`, `doing: part => …`, `done`, `result` | the same names, given `{ call, waiting }` |
| `criteria`, `failure` | `description`, for however the call ended: `({ call }) => call.state === "output_error" ? "…" : null` |
| `detail: part => …`, `render: part => …` | components given `{ call, waiting }`; declare them outside what renders the provider |
| `interaction: card => …` | `card`, a component given `{ call, waiting }`: `waiting.interaction`, `waiting.answering`, `waiting.answer(…)` |
| `toolDetail` on the provider | `defaultTool={{ detail: … }}` |
| `interactionRenderers` on the provider | `defaultTool={{ card: … }}`, reading `waiting.interaction.kind` |
| `done: () => null`, to leave a call out | `display: "hidden"`, or a function of the call; a `done` that says nothing now says the label |
| `ToolPartView`, `DataPartView` | `ToolPart`, `DataPart` of `@coldsmirk/drawboy-core` |
| `ToolPhrase`, `ToolRenderer`, `InteractionRenderer`, `InteractionCardProps` (types) | `Said`, `ComponentType<ToolCallProps>`, `ComponentType<ToolCardProps>`, `ToolCardProps` |

New: `defaultTool`, `display`, `showReasoning`.

### The kit

| gone | in its place |
| --- | --- |
| `toolbar` after the model picker and the gauge | `toolbar` **in place of them**: write `<><ModelPicker /><ContextGauge />{yours}</>` to keep all three |
| `admin`, `settingsLink` on the panel | `<ModelPicker onSwitchDefault={open} />` and `<ModelSwitcher admin settingsLink opened onClose />`, in `toolbar`. It reads the client's status again after a switch, as the panel did; `onSwitched` is for what else you keep |
| `notices={false}` | `showErrors={false}` |
| `NoticeBanner` | `ErrorBanner` |
| `<CallLine part />`, `<ToolJson part />` | `<CallLine call />`, `<ToolJson call />` |
| `ApprovalCard`, `QuestionCard` with `pending`, `answering`, `answer` | `call` and `waiting`; `QuestionCard` takes the `questions` beside them |
| `SummaryBlock` | `JsonBlock` |
| `fileToImageAttachment(file)` giving `{ dataUrl }`, `dataUrlBytes(url)` | a `ChatAttachment`, as the draft holds it, its type told by its bytes; `attachmentBytes(attachment)`, of `@coldsmirk/drawboy-core` |

New: `textareaProps` and `classNames` on the panel and the composer, `classNames` on the conversation.

### The words

A locale of your own needs `errors` (was `clientNotices`), `unsavedTurns`, `sessionUntitled`,
`compactUnchanged`, `toolError`, `toolClipped`, `toolStates.not_executed` (was `interrupted`),
`modelSwitcherReading`, `modelSwitcherUnreadable` and `modelSwitcherRefused` (were `modelSwitcherFailed`), and in
`serverErrors` a sentence for every `RefusalCode`; `emptyDescription` went. Where a tool has no label its approval reads *Approve* and *Deny*, 批准 and 拒绝.
A host's own refusal is shown in the `message` it came with, so write it for the person who reads it.

### The operator's client

| gone | in its place |
| --- | --- |
| `saveProvider(draft)`, a provider being its kind | `saveProvider(id, draft)`: an id of your choosing, with `kind` and `label` in the draft |
| `config.providers` (the kinds, each with its `id`) with `config.configs` | `config.kinds`, each with its `kind`, and `config.providers`: those set up, each whole |
| `testProvider`, `resolveModel`, `listModels` naming a stored provider by its kind | the draft with `id`, where a stored provider's key may be used |
| memory's scope `platform`, `platform_cap` | `global`, `global_cap` |
