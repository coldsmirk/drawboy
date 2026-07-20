# @coldsmirk/drawboy-core

Framework-free client core for the [drawboy](https://github.com/coldsmirk/drawboy) assistant
protocol: the frame and `UiMessage` types (hand-written, pinned by the repo's golden fixtures),
the SSE data parser, the pure frame→`UiMessage` reducer (block-id addressing, the tool state
machine, step grouping), and `createAssistantClient(adapters)` — a hand-rolled subscription
store carrying the full send-outcome reconciliation: a transport failure never guesses, it
classifies the send against the server by the identity it minted.

```ts
import { createAssistantClient } from "@coldsmirk/drawboy-core";

const client = createAssistantClient({
  transport: (path, init) => fetch(`/v1/assistant${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  }),
  // optional: sessionCache (TanStack Query seam), notify, onUnauthorized, onToolResult, onData
});

client.subscribe(() => render(client.getState()));
await client.send("现在有哪些笔记？");
```

Zero React, zero store library, two runtime dependencies (none). The React binding lives in
`@coldsmirk/drawboy-react`. The wire contract is `docs/PROTOCOL.md` in the repo.
