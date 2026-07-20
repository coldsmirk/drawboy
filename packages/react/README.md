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

import "@coldsmirk/drawboy-react/styles.css";

<AssistantProvider
  client={client}
  locale={locales.zhCN}
  toolLabels={{ save_note: "保存笔记" }}
  toolRenderers={{ /* replace one tool's card */ }}
  dataRenderers={{ /* render host data frames */ }}
  highlightCode={(code, language) => /* optional: shiki/prism markup */ null}
>
  <AssistantPanel suggestions={["现在有哪些笔记？"]} getContext={() => ({ page: "notes" })} />
</AssistantProvider>
```

The panel binds to the core client through `useSyncExternalStore`; every compound is exported,
so hosts can compose their own surface instead of the formed one.
