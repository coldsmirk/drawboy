# @coldsmirk/drawboy-core

The client of a [drawboy](https://github.com/coldsmirk/drawboy) assistant, with no framework in it:
the types of the wire (protocol 5, pinned by fixtures recorded from real turns), the parser of its
stream, the reducer from frames to messages, and two clients over them. The React binding is
`@coldsmirk/drawboy-react`; the contract is
[`docs/PROTOCOL.md`](https://github.com/coldsmirk/drawboy/blob/main/docs/PROTOCOL.md).

```ts
import { createAssistantClient } from "@coldsmirk/drawboy-core";

const client = createAssistantClient({
  transport: (path, init) => fetch(`/assistant${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  })
});

client.subscribe(() => render(client.getState()));
await client.refreshStatus();
await client.send("What notes are there?");
```

`transport` is the one thing the client needs: it puts the mount's address before the path and
carries the host's authentication. It should hand back the server's own `Response`: every answer of
drawboy's says so in the `x-drawboy-protocol` header, which is how a refusal of drawboy's or of the
host behind it is told from a gateway's. A transport that writes answers of its own in drawboy's
shape sets that header too.

## A view, and what it is at

A client is one view. Its state is one immutable snapshot per change, and `status` says what the view
is at: `idle`, `sending`, `streaming`, or `observing` — a turn the server runs that this view does not
stream, since it was opened mid-reply or the stream broke.

- **`send(text, options?)`** sends a message, or queues it behind a running turn. It never answers a
  card, and touches no draft. It resolves with where the words are now:

  | outcome | the words are |
  | --- | --- |
  | `"sent"` | in the conversation |
  | `"queued"` | in `state.queue`, until the running turn ends |
  | `"failed"` | in the draft again: they never landed |
  | `"refused"` | still the caller's: there was nothing to say, the view cannot send now, the assistant is off, or the server would not take it |

- **The draft is the client's** (`state.draft`, `setDraft`), so what the user typed outlives the view
  that drew it. Whatever comes back — a send that never landed, the queue a stop withdrew — goes into
  it, ahead of what was typed since. A host that puts words in the box writes them there.
- **What the server would refuse is not sent.** `draftObstacle(state)` says why the draft cannot go, as a
  `code` with its figures: `message_too_long`, `too_many_images`, `image_too_large`,
  `images_unsupported` or, for words that would decline an approval, `answer_too_long`. `submitDraft()`
  and `askAgain()` hold to it, reading the status first where it has not been read; `send()` holds to
  the same (`messageObstacle(state, message)`) by the status as you have read it, so read it before you
  send. `answerObstacle(state, answer)` says it of an answer to a card. `canSend(state)` says whether
  the view can send at all: the assistant is on, and nothing is loading into the view or folding it.
- **What the user submits is settled as they submit it**, before the status is read: a message of the
  conversation on view, or the answer to the card that waits. Where the reading finds another
  conversation there, another draft, or another card, `submitDraft()` and `askAgain()` are `"refused"`,
  and the draft stays.
- **`submitDraft()`** is what Enter does: it sends the draft or, where the draft is words alone and an
  approval waits, declines the approval with them for its reason.
- **`answerInteraction(id, answer)`** answers the card `id` names and no other: `"landed"`, `"stale"`
  (that card no longer waited) or `"failed"` (it reached no card, which waits still).
  `state.pendingInteraction` is the card that waits.
- **`cancel()`** stops the turn wherever it runs, one that has yet to begin among them.
- **`openSession(id)`** leaves the view as it is until the conversation is there, and the last one
  asked for is the one that stands. `newSession()`, `deleteSession(id)`, `compactSession()` and
  `askAgain()` each resolve with what they came to.
- **Models**: the status lists those the user may choose among, `selectModel(id)` picks one, and
  `currentModel(state)` is the one the next turn runs on. A queued message keeps the model it was sent
  to.

A stream that breaks is never guessed about. The client reads the record back and asks for its own
message by the id it gave it: only the server's word that it was never recorded sends the words back
to the draft.

## What the host hears

| adapter | told of |
| --- | --- |
| `onError` | every error `state.error` takes, by its `code`, with its `cause`. The state holds it by then: `client.clearError()` takes it over, and the rest are left to what draws them |
| `onUnauthorized` | every `401`; the client raises no error of its own for it |
| `onSessionChanged` | a stored conversation that changed: a turn of it ended, its context was folded, it was deleted |
| `onToolResult` | every call that ends, once: where a host refreshes what the call touched |
| `onData` | every `data` part a tool emits |

A failed request's `cause` is a `TransportError`: its `status`, its `code` — drawboy's, or the one the
host refused by; `null` where something else answered — the refusal's `message`, and `retryAfter`.

`subscribeFrames()` hands over every frame the view streams, and `readSession()` the server's record
of a conversation: what the React package's devtools are made of.

## The operator's client

`createAdminClient(transport)` speaks to the operator's mount: the providers, each under an id of its
own, so that two of one kind stand side by side (`saveProvider(id, draft)`); the models offered to
users (`saveOffered`); durable memory.
