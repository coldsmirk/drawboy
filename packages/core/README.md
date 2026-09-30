# @coldsmirk/drawboy-core

Framework-free client core for the [drawboy](https://github.com/coldsmirk/drawboy) assistant
protocol (v3): the frame and `UiMessage` types (hand-written, pinned by the repo's golden fixtures
recorded from real turns), the SSE data parser, the pure frame→`UiMessage` reducer, and two
clients:

- `createAssistantClient(adapters)` — a subscription store around the chat mount with an explicit
  turn state machine (`idle` → `sending` → `streaming`, plus `observing` for a turn the server runs
  without this view's stream). A broken stream never guesses: the client reads the session back,
  bypassing any cache, and attributes the send by the ids it minted — asking for its own message
  by id when a later one followed it; only the server's "not recorded" rolls a send back.
  Opening another conversation leaves the view whole until it has loaded. Messages sent while a turn
  runs queue behind it; `cancel()` stops the turn wherever it runs, naming it by its message id —
  a stop pressed before the server started the turn waits for its `turn_start` instead of
  dropping the request. Whatever goes back to the user (the queue a stop withdrew, a send that
  never landed, what was queued in a view that was left) collects in `handedBack` until
  `takeHandedBack()`. `subscribeFrames()` hands over every frame the view streams and
  `readSession()` reads the server's record past any cache — what the React package's devtools
  are built on. The status lists the models the user may choose; `selectModel(id)` picks one,
  `currentModel(state)` names the one the next turn runs on (the pick while it is offered, else
  the default), and every send carries it — a queued message keeps the model it was sent to, and
  opening a conversation picks the model it last ran on.
- `createAdminClient(transport)` — provider configuration, the models offered to users
  (`saveOffered`), and durable memory, over the operator mount.

```ts
import { createAssistantClient } from "@coldsmirk/drawboy-core";

const client = createAssistantClient({
  transport: (path, init) => fetch(`/assistant${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  }),
  // optional: sessionCache (a TanStack Query seam), notify, onUnauthorized (every 401),
  // onToolResult (cache invalidation), onData
});

client.subscribe(() => render(client.getState()));
await client.refreshStatus();
await client.send("现在有哪些笔记？");
```

Zero React and no store library; the one runtime dependency is `nanoid` (client-minted ids). The
React binding lives in `@coldsmirk/drawboy-react`. The wire contract is `docs/PROTOCOL.md` in the
repo.
