# @coldsmirk/drawboy-react

A [drawboy](https://github.com/coldsmirk/drawboy) assistant in React, in entries of one package, so that a
host takes on what it uses:

- **`@coldsmirk/drawboy-react`** needs no component library. It is the provider and its hooks, what a
  host says of its tools, how a message stands in the transcript, the card that waits, and the words
  for every code, in English and Chinese. A host that draws with something else takes this one alone.
- **`@coldsmirk/drawboy-react/mantine`** is the kit, drawn with Mantine 9: the formed
  `<AssistantPanel>` and `<AssistantDrawer>`, and every part they are made of.
- **`@coldsmirk/drawboy-react/fences`** reads what the model wrote in a reply for the host, and leaves it
  out of what the reader is shown.

Diagrams, sandboxed previews and math are [entries of their own](#the-kit) too.

```bash
pnpm add @coldsmirk/drawboy-core @coldsmirk/drawboy-react
pnpm add @mantine/core @mantine/hooks @mantine/code-highlight   # for the kit
```

```tsx
import { createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider } from "@coldsmirk/drawboy-react";
import { AssistantPanel } from "@coldsmirk/drawboy-react/mantine";

import "@mantine/core/styles.css";
import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/mantine/styles.css";

const client = createAssistantClient({ transport: (path, init) => fetch(`/assistant${path}`, …) });

<AssistantProvider client={client}>
  <AssistantPanel suggestions={["What notes are there?"]} />
</AssistantProvider>
```

## What a host says of its tools

A call is drawn by its tool's **face**. Every member is optional: one left out is the `defaultTool`'s,
then the kit's own, and at last the tool's name.

```tsx
const TOOLS: Record<string, ToolFace> = {
  find_notes: {
    label: "Search notes",
    doing: "Searching notes",
    done: ({ call }) => `Searched for “${queryOf(call)}”`,
    result: ({ call }) => call.state === "output_available" ? `${countOf(call)} found` : null
  },
  save_note: { label: "Save note", icon: <IconDeviceFloppy />, subject: NoteTitle, detail: NotePreview },
  open_file: { display: "hidden" }
};

<AssistantProvider client={client} tools={TOOLS} defaultTool={{ label: call => titleOf(call.name) }}>
```

| member | what it is |
| --- | --- |
| `label` | the act, as a button names it: a text, or read from the call |
| `icon` | from any set: its size and color are normalized |
| `subject` | what the call is about, beside the label |
| `doing`, `done`, `result` | what it is doing, did, and came to |
| `description` | the line beneath, however the call ended |
| `detail` | a component: the body of the approval card, and what the call's line opens onto |
| `card` | a component in place of the waiting card |
| `render` | a component that draws the call whole |
| `display` | where the call stands |

The phrases are strings, or functions given `{ call, waiting }`; a function is rendered as a component,
so it may use hooks, and `null` says nothing. `call.state` tells how the call stands, and narrows
`call.output` and `call.error`. The kit never shows an `error` by itself: it was written for the model.
What a host draws and throws gives way to what the kit would have drawn. A long output is cut for the view
(`call.clipped`), a list to its first items: what a line counts, have the tool give in its display.

> Declare components outside what renders the provider. One made anew on every render is mounted anew,
> and what the user typed into it is gone.

**`display`** is `"grouped"` (a run of calls folds into one line, which opens onto one line a call),
`"standalone"` (a line of its own) or `"hidden"` (nothing but the data the call emitted), or a function
of the call: a success left out, its failure told. A call that asked the user always stands alone,
before its answer and after it. `showReasoning={false}` leaves the model's reasoning out. While what
runs is hidden, the reply says that it works, and not at what.

```tsx
// A developer's tool: every call in a line of its own, opening onto its JSON.
<AssistantProvider client={client} defaultTool={{ display: "standalone", detail: ToolJson }}>

// A support desk: the answer, and the one card its reader decides on.
<AssistantProvider client={client} defaultTool={{ display: "hidden" }} showReasoning={false} tools={{ refund: { card: RefundCard } }}>
```

`display` decides what is drawn, and nothing else: whoever reads a conversation is sent all of it, each
tool's input and output with it. Trust your readers with what your tools read, or have the tools read
less.

**A card of the host's** is given its call and the way to answer it, which reaches that card or none:

```tsx
function RefundCard({ call, waiting }: ToolCardProps) {
  const { order, amount } = call.input as Refund;

  return (
    <Paper>
      {`${amount} back for order ${order}`}
      <Button loading={waiting.answering} onClick={() => waiting.answer({ approved: true })}>Refund</Button>
    </Paper>
  );
}
```

An approval may also be declined in words: while one waits, what is sent from the composer declines it
with those words for its reason, and the same turn goes on with them.

## The rest of the provider

- **`getContext`**: the host's context for each turn, read as the turn is sent — from the composer, a
  suggestion, a question asked again, or a start page of the host's through `useSend()`.
- **`locale`**: `en` by default, `zhCN` beside it (`locales.zhCN`), or a copy with words of your own.
  drawboy's own errors are said in it by their code; a host's refusal, in the message it came with.
- **`dataRenderers`**, by `data_type`, draw what tools emit beside their results. The kit draws one
  itself: `sources`, a list of links.
- **`fenceRenderers`**, by language, and **`markdown`** (plugins, components, `allowImage`, `math`) draw
  the prose.

**A fence may be the host's, and not the reader's.** One that is `"hidden"` is neither drawn nor copied
by the kit, at no moment of the reply being written, and `messageFences(message)` reads it: what may be
asked next, a chart's data, a patch to apply. A reply can be cut short in the middle of one, which is then
not `closed`.

```tsx
import { messageFences } from "@coldsmirk/drawboy-react/fences";

// The prompt asks the model to end a reply with a `next_questions` fence, a question to a line.
function NextQuestions({ message }: { message: UiMessage }) {
  const send = useSend();
  const lines = messageFences(message)
    .filter(({ language, closed }) => closed && language === "next_questions")
    .flatMap(({ code }) => code.split("\n"));

  return [...new Set(lines)].filter(line => line.trim() !== "").map(question => (
    <button key={question} onClick={() => void send(question)}>{question}</button>
  ));
}

<AssistantProvider client={client} fenceRenderers={{ next_questions: "hidden" }}>
  <AssistantPanel messageActions={message => <><Actions message={message} /><NextQuestions message={message} /></>} />
</AssistantProvider>
```

Beside it stands `shownMessage(message, ui)`, the message as its reader is shown it, which the kit goes by.
Whatever of yours copies a reply, or draws one, takes that: `messageText(shownMessage(message, ui))`. The
two read Markdown, so they are an entry of their own, and a host that needs neither bundles no parser.

Words can be put in the composer unsent, `client.setDraft(draft => ({ ...draft, text }))`, which leaves
the images it holds, and `useFocusComposer()` puts the cursor there.

## The kit

`<AssistantPanel>` fills the box it is given; `<AssistantDrawer opened>` docks it at the window's edge,
beside a page that stays in use. What the panel draws can be replaced:

| prop | |
| --- | --- |
| `toolbar` | in place of the model picker and the context gauge; give `<ModelPicker />` and `<ContextGauge />` back beside a control of yours |
| `headerActions` | before the history and new-conversation buttons |
| `suggestions`, `emptyState` | for a conversation not begun |
| `messageActions` | under each settled reply, in place of its copy button |
| `placeholder`, `textareaProps` | the composer's box; a key your `onKeyDown` takes is not the composer's |
| `confirmImages` | asked with the files before images come into the draft, picked, pasted or dropped: they come in where it answers `true`, or a promise of it; for a host that says first where they go |
| `showErrors` | `false` for a host that tells of every error itself (the client's `onError`); one that takes over some clears those there, `client.clearError()` |
| `classNames` | the panel's own parts; `Composer` and `Conversation` take theirs |

It is composed of what is exported beside it, and a surface of your own may be too: `Conversation`,
`Message`, `MessagePart`, `Activity`, `CallLine`, `CallCard`, `ApprovalCard`, `QuestionCard`, `TurnLine`,
`UserWords`, `Reasoning`, `Markdown`, `CodeBlock`, `JsonBlock`, `ToolJson`, `ToolArguments`, `ToolImages`,
`Sources`, `ImageThumb`, `CompactionMarker`, `Composer`, `ModelPicker`, `ContextGauge`, `ErrorBanner`,
`SessionMenu`, `Suggestions`, `Actions`, `ModelSwitcher`, `AssistantDevtools`.

**Models**: the picker names the model the next message goes to, and is a menu where the operator offers
several. For an operator, `<ModelPicker onSwitchDefault={…} />` opens a `<ModelSwitcher admin={…} />`,
which changes the default for everyone; compose the two in `toolbar`.

**Renderers that execute or fetch** are entries of their own, so a host bundles and installs only those
it offers, and answers for their versions itself:

| | import | install |
| --- | --- | --- |
| diagrams | `fenceRenderers={{ mermaid }}` from `…/mantine/mermaid` | `mermaid` |
| sandboxed previews | `fenceRenderers={{ html }}` from `…/mantine/html` | nothing |
| math, `$$…$$` | `markdown={{ math }}` from `…/math`, with `…/math.css` | `remark-math`, `rehype-katex`, `katex` |

Left out, a diagram, a preview or a formula stays its source. The first two draw with Mantine; math
does not.

**Model output is untrusted.** A remote image does not load: it is a link the user may open, since a URL
the model was talked into would carry the conversation away without a click; `markdown.allowImage`
admits those you trust. Links open in a new tab without the opener or the referrer. A diagram that would
load something as it renders shows its source, and renders on request; none brings CSS, theme variables
or fonts of its own. An `html` fence runs on request alone, sandboxed, without access to the page or the
network, and a preview that navigates away is closed. Under all of it a Content-Security-Policy is the
guarantee: `img-src` for what loads, `frame-src` for where a preview can go.

**Chinese, Japanese and Korean** are read as they are written, with no space beside a mark or after an
address: `**状态：**已批准` is bold, which CommonMark would leave as its asterisks, and an address ends at the
full-width punctuation after it.

**Code** is drawn by Mantine's [`CodeHighlight`](https://mantine.dev/x/code-highlight/), and the
highlighter is the host's: wrap the application in `CodeHighlightAdapterProvider` with a shiki,
highlight.js or custom adapter, or code is plain text in the same frame.

**A long conversation** costs what its visible part costs: the transcript is virtualized. It opens at
the latest message, follows a reply while the reader is at the end, and never pulls back one who
scrolled up. A message out of reach unmounts, and the reader's choices in it come back with it; a
component of yours keeps its own with `useViewState`, which is `useState` kept by its place in the
transcript, and gives each of several stateful children a `ViewStateScope`. What holds the focus, a
selection or a waiting card is never unmounted. Only the latest message is a live region.

**Beside the host's dialogs**: the panel is not modal. An Escape pressed in it, or in a menu or dialog
it opened, never closes a dialog of the host's.

**Devtools**: `<AssistantDevtools />`, inside the provider, logs every frame of the turns the view
streams, exports a turn in the shape the fixtures have, and holds the view against the server's record.

**Theming**: plain CSS on custom properties, each falling back to a token of Mantine's. Set any on a
container: `--drawboy-surface`, `--drawboy-surface-raised`, `--drawboy-surface-hover`,
`--drawboy-surface-sunken`, `--drawboy-line`, `--drawboy-line-input`, `--drawboy-shadow-edge`,
`--drawboy-shadow-raised`, `--drawboy-accent`, `--drawboy-muted`, `--drawboy-ok`, `--drawboy-failed`,
`--drawboy-waiting`, `--drawboy-radius`, `--drawboy-radius-card`, `--drawboy-radius-bubble`,
`--drawboy-radius-input`, `--drawboy-card-width`, `--drawboy-pad`, `--drawboy-message-gap`,
`--drawboy-user-bubble`, `--drawboy-code-bg`, `--drawboy-table-header`, `--drawboy-drop-veil`,
`--drawboy-foot-max`, `--drawboy-drawer-z`, `--drawboy-html-preview-height`.

## Without Mantine

The main entry has all but the drawing: `transcriptBlocks` says how a message's parts stand (a message
that may hold a fence you hide, as `shownMessage` gives it), `useWaitingCard(call)` is the card a call
waits behind, `ToolSaid`, `ToolOutcome`, `ToolSubject` and `ToolIcon` are the host's words and the kit's
without a style, and `turnEndWords`, `errorWords` and `obstacleWords` say a code in the locale's words.

```tsx
function Call({ call }: { call: ToolPart }) {
  const waiting = useWaitingCard(call);
  const { label } = useToolLabel(call);

  // An approval is a press; a question has its own `questions` to draw, and answers by their ids.
  if (waiting?.interaction.kind === "question") {
    return <Questions asked={waiting.interaction.questions} onAnswer={answers => waiting.answer({ answers })} />;
  }

  return waiting
    ? <button onClick={() => waiting.answer({ approved: true })}>{label}</button>
    : <p><ToolSaid call={call} /><ToolOutcome call={call} /></p>;
}

function Reply({ message }: { message: Extract<UiMessage, { role: "assistant" }> }) {
  const ui = useAssistantUi();

  return transcriptBlocks(message.parts, ui).map(block => …);
}

function Box() {
  const client = useAssistant();
  const submitDraft = useSubmitDraft();
  const text = useAssistantSelector(state => state.draft.text);

  return (
    <form onSubmit={event => { event.preventDefault(); void submitDraft(); }}>
      <input value={text} onChange={event => client.setDraft(draft => ({ ...draft, text: event.target.value }))} />
    </form>
  );
}
```

`packages/react/src/mantine/hosts.test.tsx` has it whole, with five other hosts beside it.
`useAssistantSelector` subscribes a component to the slice of the state it reads. No entry holds state of
its own that matters: a view without React is `@coldsmirk/drawboy-core` alone.
