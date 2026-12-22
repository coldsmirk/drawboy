// The whole integration, in one screen: a client over the example server's chat mount, the provider
// with the demo's words for its tools, and the formed panel.

import type { Transport } from "@coldsmirk/drawboy-core";
import type { ToolFace } from "@coldsmirk/drawboy-react";

import { createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider } from "@coldsmirk/drawboy-react";
import { AssistantPanel } from "@coldsmirk/drawboy-react/mantine";

// A transport owns its mount's base URL (the Vite proxy forwards /assistant to the Rust host) and, in
// a real deployment, the request's authentication.
const transport: Transport = (path, init) => fetch(`/assistant${path}`, {
  method: init.method,
  headers: init.body === undefined ? undefined : { "content-type": "application/json" },
  body: init.body === undefined ? undefined : JSON.stringify(init.body),
  signal: init.signal
});

const client = createAssistantClient({ transport });

// What the demo's rule-driven model answers to.
const SUGGESTIONS = [
  "What notes are there?",
  "Save a note: buy milk",
  "Help me decide how to sort my notes"
];

const TOOLS: Record<string, ToolFace> = {
  list_notes: {
    label: "List notes",
    doing: "Listing the notes",
    done: "Listed the notes"
  },
  save_note: { label: "Save note" }
};

export function App() {
  return (
    <AssistantProvider client={client} tools={TOOLS}>
      <div className="demo-shell">
        <AssistantPanel suggestions={SUGGESTIONS} />
      </div>
    </AssistantProvider>
  );
}
