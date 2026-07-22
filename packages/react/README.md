# @coldsmirk/drawboy-react

Mantine 9 chat UI for the [drawboy](https://github.com/coldsmirk/drawboy) assistant protocol:
compound components (`Conversation`, `Message`, `Composer`, `ToolCard` with
Header/Input/Output, `ApprovalCard`/`QuestionCard`, `Reasoning`, `ContextGauge`,
`ModelSwitcher`, `CompactionMarker`, `Suggestions`, `Sources`, `Actions`, `CodeBlock`,
`ImageThumb`, `Shimmer`) and the formed `<AssistantPanel>`/`<AssistantDrawer>` composed from
them. Plain CSS on `--drawboy-*` custom properties with Mantine-token fallbacks — no Tailwind
required. English labels by default; a zh-CN pack ships as `locales.zhCN`.

```tsx
import { createAssistantClient } from "@coldsmirk/drawboy-core";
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
  dataRenderers={{ /* render host data frames */ }}
>
  <AssistantPanel suggestions={["现在有哪些笔记？"]} getContext={() => ({ page: "notes" })} />
</AssistantProvider>
```

`tools` is the per-tool registry: `label` names the card (and the approval card), `icon` leads
its header (any icon set — size and color are normalized; omitted names fall back to the
built-in tools' icons, then a generic tool glyph), `render` replaces the card wholesale.

Code blocks render through Mantine's [`CodeHighlight`](https://mantine.dev/x/code-highlight/);
which highlighter runs is the host's choice. Wrap your app in `CodeHighlightAdapterProvider`
with a shiki / highlight.js / custom adapter — without it, code renders as plain text with the
same chrome:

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

The panel binds to the core client through `useSyncExternalStore`; every compound is exported,
so hosts can compose their own surface instead of the formed one.
