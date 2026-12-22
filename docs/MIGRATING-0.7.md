# Moving a host from 0.6 to 0.7

0.7 speaks protocol 5: the server and the page move together, and a page that has not says
`protocol_mismatch`. This document lists what went, and what stands in its place.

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

`TransportError.code` is `string | null`, and `retryAfter` (seconds) is new.

### The client

| gone | in its place |
| --- | --- |
| adapter `notify`, `state.notice`, `dismissNotice()`, `AssistantNotice` | `onError`, `state.error`, `clearError()`, `AssistantError` (`error` is now `cause`) |
| notice `compact_noop` | `compactSession()` resolves `"unchanged"` |
| adapter `sessionCache` | `onSessionChanged(id)`: refresh what you keep of that conversation. The client reads the server itself |
| `fillDraft(text)` | `setDraft({ text, attachments: [] })`, or `setDraft(draft => …)` to add to what is there |
| `state.handedBack`, `takeHandedBack()` | `state.draft`: what comes back is in it already |
| `send()` that declined a waiting approval | `submitDraft()`. **`send()` never answers a card**: a host that relied on it writes the draft and submits it |
| `send()` resolving `"completed"`, `"rolled_back"`, `"answered"` | `"sent"`, `"queued"`, `"failed"`, `"refused"`, known as the message lands. For the turn's end, watch `state.status` |
| `answerInteraction(answer)` | `answerInteraction(id, answer)`, resolving `"landed"`, `"stale"` or `"failed"` |
| `askAgain(context)`, `compactSession()` | both take `{ context, model }` |
| `openSession()` resolving nothing, `deleteSession()` a boolean | each resolves what it came to: `"opened"`, `"superseded"`, …; `"deleted"`, `"busy"`, `"failed"` |
| `answersApproval(state)` | `waitingApproval(state)`: the approval itself, or `null` |
| `ToolResult`, given to `onToolResult` | the call's own part, a `ToolPart` |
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
| `ToolPhrase`, `ToolRenderer`, `InteractionCardProps` (types) | `Said`, `ComponentType<ToolCallProps>`, `ToolCardProps` |

New: `defaultTool`, `display`, `showReasoning`.

### The kit

| gone | in its place |
| --- | --- |
| `toolbar` after the model picker and the gauge | `toolbar` **in place of them**: write `<><ModelPicker /><ContextGauge />{yours}</>` to keep all three |
| `admin`, `settingsLink` on the panel | `<ModelPicker onSwitchDefault={open} />` and `<ModelSwitcher admin settingsLink opened onClose onSwitched />`, in `toolbar` |
| `notices={false}` | `showErrors={false}` |
| `NoticeBanner` | `ErrorBanner` |
| `<CallLine part />`, `<ToolJson part />` | `<CallLine call />`, `<ToolJson call />` |
| `ApprovalCard`, `QuestionCard` with `pending`, `answering`, `answer` | `call` and `waiting`; `QuestionCard` takes the `questions` beside them |
| `SummaryBlock` | `JsonBlock` |
| `fileToImageAttachment(file)` giving `{ dataUrl }`, `dataUrlBytes(url)` | a `ChatAttachment`, as the draft holds it; `attachmentBytes(attachment)` |

New: `textareaProps` and `classNames` on the panel and the composer, `classNames` on the conversation.

### The words

A locale of your own needs `errors` (was `clientNotices`), `unsavedTurns`, `sessionUntitled`,
`compactUnchanged`, `toolError`, `toolClipped`, and `toolStates.not_executed` (was `interrupted`);
`emptyDescription` went. Where a tool has no label its approval reads *Approve* and *Deny*, 批准 and 拒绝.
A host's own refusal is shown in the `message` it came with, so write it for the person who reads it.

### The operator's client

| gone | in its place |
| --- | --- |
| `saveProvider(draft)`, a provider being its kind | `saveProvider(id, draft)`: an id of your choosing, with `kind` and `label` in the draft |
| `config.providers` (the kinds) with `config.configs` | `config.kinds`, and `config.providers`: those set up, each whole |
| `testProvider`, `resolveModel`, `listModels` naming a stored provider by its kind | the draft with `id`, where a stored provider's key may be used |
| memory's scope `platform`, `platform_cap` | `global`, `global_cap` |
