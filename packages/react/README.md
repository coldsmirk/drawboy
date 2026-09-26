# @coldsmirk/drawboy-react

Mantine 9 chat UI for the [drawboy](https://github.com/coldsmirk/drawboy) assistant protocol:
compound components (`Conversation`, `MessageList`, `Message` / `MessagePart`, `Composer`,
`ToolCard` with Header/Input/Output, `ApprovalCard` / `QuestionCard`, `Reasoning`,
`ContextGauge`, `ModelSwitcher`, `CompactionMarker`, `NoticeBanner`, `SessionMenu`,
`Suggestions`, `Sources`, `Actions`, `CodeBlock`, `MermaidBlock`, `HtmlBlock`, `ImageThumb`,
`Shimmer`) and the formed `<AssistantPanel>` / `<AssistantDrawer>` composed from them. Plain CSS
on `--drawboy-*` custom properties with Mantine-token fallbacks — no Tailwind required. English
labels by default; a zh-CN pack ships as `locales.zhCN`.

```tsx
import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantPanel, AssistantProvider, locales } from "@coldsmirk/drawboy-react";

import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/styles.css";

<AssistantProvider
  client={client}
  locale={locales.zhCN}
  tools={{
    save_note: { label: "保存笔记", icon: <IconDeviceFloppy /> },
    note_stats: { render: part => <NoteStatsCard part={part} /> }
  }}
  dataRenderers={{ "notes.saved": part => <SavedNote payload={part.payload} /> }}
  markdown={{ allowImage: url => url.startsWith("https://cdn.example.com/") }}
>
  <AssistantPanel
    suggestions={["现在有哪些笔记？"]}
    getContext={() => ({ page: "notes" })}
    admin={isOperator ? adminClient : undefined}
  />
</AssistantProvider>
```

- **`tools`** is the per-tool registry: `label` names the card (and the approval card), `icon`
  leads its header (any icon set — size and color are normalized), `render` replaces the card
  wholesale, `interaction` replaces the tool's approval or question card.
- **`interactionRenderers`** (by card kind), **`dataRenderers`** (by `data_type`), and
  **`fenceRenderers`** (fenced code by language; `mermaid` diagrams and sandboxed `html` previews
  ship by default, `null` turns one off) are the other override points. A renderer that throws
  falls back to the default rendering — it never takes the panel down.
- **Model output is untrusted.** By default remote images do not load (each renders as a link the
  user may open — a prompt-injected image URL would otherwise leak data without a click); links
  open in a new tab without the opener or the referrer; `$$…$$` is math (single dollars are
  currency); an `html` fence runs only on request, sandboxed — no access to the page, no fetches —
  and a preview that navigates away is closed.
  `markdown.allowImage` admits images you trust.
- **`admin`** (an `AdminClient`, operators only) turns the model chip into the model switcher.
- The panel's slots: `headerActions`, `toolbar`, `messageActions`, `emptyState`, `settingsLink`,
  and `notices={false}` when the host surfaces the client's notices itself (`notify`).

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

Heavy renderers load on first use: KaTeX with the first formula, mermaid with the first diagram
that scrolls into view. State flows through `useSyncExternalStore`; `useAssistantSelector`
subscribes a component to the slice it reads. Every compound is exported, so hosts can compose
their own surface instead of the formed one.

**Theming**: set any of these on a container — `--drawboy-surface`, `--drawboy-surface-raised`,
`--drawboy-surface-hover`, `--drawboy-line`, `--drawboy-line-input`, `--drawboy-accent`,
`--drawboy-muted`, `--drawboy-ok`, `--drawboy-failed`, `--drawboy-denied`, `--drawboy-waiting`,
`--drawboy-radius`, `--drawboy-radius-input`, `--drawboy-pad`, `--drawboy-message-gap`,
`--drawboy-user-bubble`, `--drawboy-code-bg`, `--drawboy-table-header`, `--drawboy-drop-veil`,
`--drawboy-foot-max`, `--drawboy-drawer-z`, `--drawboy-html-preview-height`.
