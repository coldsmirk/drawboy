// The whole integration, in one screen: a client wired to the example server's chat mount, an
// admin client on its operator mount (the demo's one user is its operator, so the model chip
// switches providers), the provider carrying the zh-CN locale pack and the demo's tool labels,
// and the formed panel.

import type { Transport } from "@coldsmirk/drawboy-core";

import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import { AssistantPanel } from "@coldsmirk/drawboy-react/mantine";

// A transport owns its mount's base URL (the Vite proxy forwards /assistant to the Rust host)
// and would own auth headers in a real deployment.
function transportAt(base: string): Transport {
  return (path, init) => fetch(`${base}${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  });
}

const client = createAssistantClient({ transport: transportAt("/assistant") });
const admin = createAdminClient(transportAt("/assistant/admin"));

const SUGGESTIONS = [
  "现在有哪些笔记？",
  "保存一条笔记：买牛奶",
  "帮我决定笔记的整理方式"
];

export function App() {
  return (
    <AssistantProvider
      client={client}
      getContext={() => { return { page: "notes-demo" }; }}
      locale={locales.zhCN}
      tools={{
        list_notes: {
          label: "查询笔记",
          doing: "正在查询笔记",
          done: "查询了笔记"
        },
        save_note: { label: "保存笔记" }
      }}
    >
      <div className="demo-shell">
        <AssistantPanel
          admin={admin}
          suggestions={SUGGESTIONS}
        />
      </div>
    </AssistantProvider>
  );
}
