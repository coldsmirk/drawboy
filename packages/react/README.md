# @coldsmirk/drawboy-react

Mantine 9 chat UI for the [drawboy](https://github.com/coldsmirk/drawboy) assistant protocol:
compound components (`Conversation`, `Message` / `MessagePart`, `Composer`,
`ToolCard` with Header/Input/Output, `ApprovalCard` / `QuestionCard`, `Reasoning`,
`ContextGauge`, `ModelPicker`, `ModelSwitcher`, `CompactionMarker`, `NoticeBanner`, `SessionMenu`,
`Suggestions`, `Sources`, `Actions`, `CodeBlock`, `ImageThumb`, `Shimmer`) and the formed
`<AssistantPanel>` / `<AssistantDrawer>` composed from them. Plain CSS on `--drawboy-*` custom
properties with Mantine-token fallbacks — no Tailwind required. English labels by default; a
zh-CN pack ships as `locales.zhCN`. What executes or fetches as it renders — diagrams, sandboxed
previews, math — is an entry of its own, which a host opts into (below).

```tsx
import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantPanel, AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import { html } from "@coldsmirk/drawboy-react/html";
import { math } from "@coldsmirk/drawboy-react/math";
import { mermaid } from "@coldsmirk/drawboy-react/mermaid";

import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/styles.css";
import "@coldsmirk/drawboy-react/math.css";

<AssistantProvider
  client={client}
  locale={locales.zhCN}
  tools={{
    save_note: { label: "保存笔记", icon: <IconDeviceFloppy /> },
    note_stats: { render: part => <NoteStatsCard part={part} /> }
  }}
  dataRenderers={{ "notes.saved": part => <SavedNote payload={part.payload} /> }}
  fenceRenderers={{ mermaid, html }}
  markdown={{ math, allowImage: url => url.startsWith("https://cdn.example.com/") }}
>
  <AssistantPanel
    suggestions={["现在有哪些笔记？"]}
    getContext={() => ({ page: "notes" })}
    admin={isOperator ? adminClient : undefined}
  />
</AssistantProvider>
```

- **`tools`** is the per-tool registry: `label` names the card (and the approval card), `icon`
  leads its header (any icon set — size and color are normalized), `subject` names what a call is
  about in the host's own terms (a component given the call's input — it may look the record up)
  beside the label on the card's header and on the approval card, where the arguments carry only
  an id; `render` replaces the card wholesale, `interaction` replaces the tool's approval or
  question card.
- **`interactionRenderers`** (by card kind), **`dataRenderers`** (by `data_type`), and
  **`fenceRenderers`** (fenced code by language; a fence no renderer takes is a code block) are
  the other override points. A renderer that throws falls back to the default rendering — it
  never takes the panel down.
- **Renderers that execute or fetch are opted into**, each an entry of its own, so a host bundles
  only those it offers and a host under a strict Content-Security-Policy offers none:
  `@coldsmirk/drawboy-react/mermaid` (`fenceRenderers={{ mermaid }}`, diagrams),
  `@coldsmirk/drawboy-react/html` (`fenceRenderers={{ html }}`, sandboxed previews) and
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
- The panel's slots: `headerActions`, `toolbar`, `messageActions`, `emptyState`, `settingsLink`,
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
of reach unmounts, so the reader's choices inside it — an opened tool card, an expanded code
block, a diagram's source view — live in view state that comes back with it; a host renderer
keeps its own with `useViewState` (`useState`'s signature, kept per message and part), and
gives each of several stateful children in one part — two `JsonBlock`s, say — its own
`ViewStateScope`. The messages holding the reader's focus (a control in it, or a modal opened
from it) or the ends of a text selection stay mounted wherever the transcript scrolls. Only the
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
`--drawboy-surface-hover`, `--drawboy-line`, `--drawboy-line-input`, `--drawboy-accent`,
`--drawboy-muted`, `--drawboy-ok`, `--drawboy-failed`, `--drawboy-denied`, `--drawboy-waiting`,
`--drawboy-radius`, `--drawboy-radius-input`, `--drawboy-pad`, `--drawboy-message-gap`,
`--drawboy-user-bubble`, `--drawboy-code-bg`, `--drawboy-table-header`, `--drawboy-drop-veil`,
`--drawboy-foot-max`, `--drawboy-foot-max-parked`, `--drawboy-drawer-z`, `--drawboy-html-preview-height`.
