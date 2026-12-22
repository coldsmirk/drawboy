# @coldsmirk/drawboy-react

React bindings for the [drawboy](https://github.com/coldsmirk/drawboy) assistant protocol, in two
entries:

- **`@coldsmirk/drawboy-react`** needs no component library: `<AssistantProvider>` and its hooks,
  the types of what a host draws, the fixed words (English by default; a zh-CN pack ships as
  `locales.zhCN`), image intake and `messageText`. A host that draws with something else takes
  this one alone.
- **`@coldsmirk/drawboy-react/mantine`** is a Mantine 9 chat UI: compound components
  (`Conversation`, `Message` / `MessagePart`, `Composer`, `CallLine`, `ApprovalCard` /
  `QuestionCard`, `ToolArguments` / `ToolJson`, `UserWords`, `Reasoning`, `ContextGauge`,
  `ModelPicker`, `ModelSwitcher`, `CompactionMarker`, `NoticeBanner`, `SessionMenu`,
  `Suggestions`, `Sources`, `Actions`, `CodeBlock`, `ImageThumb`) and the formed
  `<AssistantPanel>` / `<AssistantDrawer>` composed from them. Plain CSS on `--drawboy-*` custom
  properties with Mantine-token fallbacks (`@coldsmirk/drawboy-react/mantine/styles.css`) — no
  Tailwind required. Mantine is an optional peer: install `@mantine/core`, `@mantine/hooks` and
  `@mantine/code-highlight` beside this entry.

What executes or fetches as it renders — diagrams, sandboxed previews, math — is an entry of its
own, which a host opts into (below).

```tsx
import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import { AssistantPanel } from "@coldsmirk/drawboy-react/mantine";
import { html } from "@coldsmirk/drawboy-react/mantine/html";
import { mermaid } from "@coldsmirk/drawboy-react/mantine/mermaid";
import { math } from "@coldsmirk/drawboy-react/math";

import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/mantine/styles.css";
import "@coldsmirk/drawboy-react/math.css";

<AssistantProvider
  client={client}
  locale={locales.zhCN}
  tools={{
    find_notes: { label: "查找笔记", doing: "正在查找笔记", done: "查找了笔记", result: part => `${countOf(part)} 条` },
    save_note: { label: "保存笔记", icon: <IconDeviceFloppy />, subject: NoteTitle, detail: part => <Note input={part.input} /> },
    note_stats: { render: part => <NoteStatsCard part={part} /> }
  }}
  getContext={() => ({ page: "notes" })}
  dataRenderers={{ "notes.saved": part => <SavedNote payload={part.payload} /> }}
  fenceRenderers={{ mermaid, html }}
  markdown={{ math, allowImage: url => url.startsWith("https://cdn.example.com/") }}
>
  <AssistantPanel
    suggestions={["现在有哪些笔记？"]}
    placeholder="提问，或让助手替您整理笔记"
    admin={isOperator ? adminClient : undefined}
  />
</AssistantProvider>
```

- **What a turn looked at is one line.** A run of calls that ask nothing of the user — with the
  reasoning between them — folds into a line in words: what it is doing, then what it did and what
  came of it; opened, one line per call. **`tools`** gives the words, per tool: `doing`, `done`, the
  `result` ("3 条"), and the `criteria` the call went by. Each is a string, or drawn from the call — as
  a component, so it may look a record up. Left out, the line says the `label`. A call that did not
  succeed says so, in the line as beneath it.
- **A call that asks the user stands in its own place.** While it waits, its card is there, in the
  transcript; answered, it is one line — `label`, `subject` (what it is about, in the host's own
  terms: a component given the call's input), how it came out, and the `failure` where it did not
  succeed. `detail` is
  what the call asks and left in full: the card's body, and what the line opens onto. `label` names
  the card's button too, and may read the act from the input; `icon` is the act's (any icon set —
  size and color are normalized). `interaction` replaces the tool's card, `render` draws the call
  whole, in a place of its own.
- **No JSON unasked.** A host that wants a call's arguments and answer as they went over the wire
  gives `ToolJson` — for one tool as its `detail`, for every tool as the provider's `toolDetail`.
- **An approval can be answered in words.** While one waits, what is sent from the composer declines
  it and says what to do instead; the same turn reads it, and may ask again with the change. The words
  stand after the call as the user's own message.
- **A failed turn is asked again** from the line that says why it stopped: the question is sent again,
  under the record of the first.
- **`getContext`** is the host's context for each turn, read as it is sent — from the composer, a
  suggestion, a question asked again, or a host's own start page through `useSend()`.
- **Words can be put in the box**, unsent: `client.fillDraft(text)`; `useFocusComposer()` puts the
  cursor there. Both wait for a composer that is not mounted yet.
- **`interactionRenderers`** (by card kind), **`dataRenderers`** (by `data_type`), and
  **`fenceRenderers`** (fenced code by language; a fence no renderer takes is a code block) are
  the other override points. A renderer that throws falls back to the default rendering — it
  never takes the panel down.
- **Renderers that execute or fetch are opted into**, each an entry of its own, so a host bundles
  only those it offers and a host under a strict Content-Security-Policy offers none:
  `@coldsmirk/drawboy-react/mantine/mermaid` (`fenceRenderers={{ mermaid }}`, diagrams),
  `@coldsmirk/drawboy-react/mantine/html` (`fenceRenderers={{ html }}`, sandboxed previews) and
  `@coldsmirk/drawboy-react/math` (`markdown={{ math }}`, KaTeX, with its stylesheet
  `@coldsmirk/drawboy-react/math.css` and the fonts it loads). Left out, a diagram, a preview or a
  formula stays its source.
- **Model output is untrusted.** By default remote images do not load (each renders as a link the
  user may open — a prompt-injected image URL would otherwise leak data without a click); links
  open in a new tab without the opener or the referrer; with math, `$$…$$` is a formula (single
  dollars are currency); a `mermaid` diagram that would load something as it renders (an image shape, an actor
  icon, a tag in a label, a `url()` in its styles) shows its source and renders only on request
  once its message is finished — its requests then carry the page's referrer policy, as mermaid
  sets none per image — and no diagram brings CSS, theme variables, or fonts of its own; an
  `html` fence runs only on request, sandboxed — no access to the page, no fetches — and a
  preview whose frame navigates away is closed (unseen, when the navigation cuts the preview's
  own load short).
  `markdown.allowImage` admits images you trust. A Content-Security-Policy stays the
  platform-level guarantee: `img-src` for what loads, `frame-src` for where a preview can
  navigate (the preview itself is `srcdoc`, which `frame-src` leaves alone).
- **Models**: the composer names the model the next message goes to. When the operator offers
  more than one (`PUT /config/offered`), it becomes a menu the user picks from; the pick holds for
  the view, and opening a conversation picks the model it last ran on. Image input and the
  context gauge follow the picked model.
- **`admin`** (an `AdminClient`, operators only) adds the switcher for the deployment's default
  model to that control.
- The panel's slots: `placeholder`, `headerActions`, `toolbar`, `messageActions`, `emptyState`, `settingsLink`,
  and `notices={false}` when the host surfaces the client's notices itself (`notify`).
- **Beside the host's dialogs**: a panel is not modal, so a host may keep its own dialogs open
  while the user talks to the assistant. An Escape pressed anywhere in the kit — the panel, a
  dropdown it opened, one of its dialogs — never closes a host dialog: what takes focus there
  carries Mantine's handled mark (`data-mantine-stop-propagation`), and the kit's dialogs close
  on their own Escape.

Code blocks render through Mantine's [`CodeHighlight`](https://mantine.dev/x/code-highlight/);
which highlighter runs is the host's choice. Wrap your app in `CodeHighlightAdapterProvider` with
a shiki / highlight.js / custom adapter — without it, code renders as plain text with the same
chrome (and streaming code is highlighted once, when it settles):

```tsx
import { CodeHighlightAdapterProvider, createShikiAdapter } from "@mantine/code-highlight";

const shikiAdapter = createShikiAdapter(async () => {
  const { createHighlighter } = await import("shiki");

  return await createHighlighter({ langs: ["ts", "json", "bash"], themes: [] });
});

<CodeHighlightAdapterProvider adapter={shikiAdapter}>
  {/* your app */}
</CodeHighlightAdapterProvider>
```

**Long conversations** cost what their visible part costs: `Conversation` virtualizes the
transcript with [TanStack Virtual](https://tanstack.com/virtual), mounting only the messages near
the viewport. It opens at the latest message, follows a streaming reply while the reader is at
the bottom, never pulls a reader who scrolled up back down (a button jumps to the latest), and
keeps what is being read in place while messages above it are measured. A message scrolled out
of reach unmounts, so the reader's choices inside it — an opened line, an expanded code
block, a diagram's source view — live in view state that comes back with it; a host renderer
keeps its own with `useViewState` (`useState`'s signature, kept per message and part), and
gives each of several stateful children in one part — two `JsonBlock`s, say — its own
`ViewStateScope`. The messages holding the reader's focus (a control in it, or a modal opened
from it), the ends of a text selection, or a card that waits stay mounted wherever the transcript
scrolls, and the button back to the latest says that a card waits there. Only the
latest message is a live region: assistive technology hears new messages, not history mounting
as the reader scrolls.

**Devtools**: `<AssistantDevtools />` (inside the provider, beside the panel, in development)
logs every frame of the turns the view streams — each with its time into the turn, runs of deltas
folded into one row, each expandable to its JSON — exports a turn in the recorded fixtures' shape
(`{ frames, messages }`), and checks the view against the server's record of the session: the
client's reducer and the server's derivation must agree, and the first place they part is named.
The playground mounts it behind its Devtools switch.

The renderers a host opts into load on first use: KaTeX with the first formula, mermaid with the
first diagram.
State flows through `useSyncExternalStore`; `useAssistantSelector` subscribes a component to the
slice it reads. Every compound is exported, so hosts can compose their own surface instead of the
formed one.

**Theming**: set any of these on a container — `--drawboy-surface`, `--drawboy-surface-raised`,
`--drawboy-surface-hover`, `--drawboy-surface-sunken`, `--drawboy-line`, `--drawboy-line-input`,
`--drawboy-shadow-edge`, `--drawboy-shadow-raised`, `--drawboy-accent`, `--drawboy-muted`,
`--drawboy-ok`, `--drawboy-failed`, `--drawboy-waiting`, `--drawboy-radius`,
`--drawboy-radius-card`, `--drawboy-radius-bubble`, `--drawboy-radius-input`, `--drawboy-card-width`,
`--drawboy-pad`, `--drawboy-message-gap`, `--drawboy-user-bubble`, `--drawboy-code-bg`,
`--drawboy-table-header`, `--drawboy-drop-veil`, `--drawboy-foot-max`, `--drawboy-drawer-z`,
`--drawboy-html-preview-height`.
