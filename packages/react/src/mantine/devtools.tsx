// The devtools: the frame log of the turns this view streams — every frame with its time into the
// turn (a run of deltas folded into one row), a turn's export in the recorded fixtures' shape
// (`{ frames, messages }`), and a check of the view against the server's record of the session:
// the client's reducer and the server's derivation must agree (one UiMessage shape, two
// sources). Developer tooling, mounted where a host's developers look — its labels are English
// and not localized.

import type { Frame, FrameLogEntry, UiMessage } from "@coldsmirk/drawboy-core";

import { Badge, Button, Group, ScrollArea, Stack, Text, UnstyledButton } from "@mantine/core";
import { useEffect, useState } from "react";

import { useAssistant, useAssistantSelector } from "../context";
import { JsonBlock } from "./code-block";

/**
 * Turns kept in the log; the oldest go first.
 */
const TURN_LIMIT = 50;

/**
 * Frames that stream in runs: consecutive ones of a stream fold into one row.
 */
const DELTAS: ReadonlySet<Frame["type"]> = new Set(["text_delta", "reasoning_delta", "tool_input_delta"]);

/**
 * How much of a value a row's summary shows.
 */
const SUMMARY_CHARS = 80;

interface LoggedFrame {
  frame: Frame;
  at: number;
}

export interface LoggedTurn {
  id: number;
  sessionId: string | null;
  /**
   * Where the turn's messages start in the view (its user message, when it streamed from a send).
   */
  from: number;
  frames: LoggedFrame[];
  /**
   * How the stream ended; absent while it runs.
   */
  end?: { finished: boolean; at: number };
}

type Parity
  = | { state: "checking" }
    | { state: "agrees"; count: number }
    | { state: "differs"; path: string }
    | { state: "failed"; message: string };

// The log with `entry` added: a turn opens at `turn_start` (or at any frame no open turn takes),
// and the end of a stream closes the open one. `view` is where the view stood as the entry came.
function withEntry(
  turns: readonly LoggedTurn[],
  entry: FrameLogEntry,
  view: { sessionId: string | null; from: number }
): readonly LoggedTurn[] {
  const last = turns.at(-1);
  const open = last?.end === undefined ? last : undefined;

  if (entry.kind === "end") {
    return open ? [...turns.slice(0, -1), { ...open, end: { finished: entry.finished, at: entry.at } }] : turns;
  }

  const logged = { frame: entry.frame, at: entry.at };

  if (open && entry.frame.type !== "turn_start") {
    return [...turns.slice(0, -1), { ...open, frames: [...open.frames, logged] }];
  }

  const turn: LoggedTurn = {
    id: (last?.id ?? 0) + 1,
    sessionId: entry.frame.type === "turn_start" ? entry.frame.session_id : view.sessionId,
    from: view.from,
    frames: [logged]
  };

  return [...turns, turn].slice(-TURN_LIMIT);
}

/**
 * A turn as the recorded fixtures hold one: its frames, and the messages the view shows for it.
 */
export function turnExport(turn: LoggedTurn, messages: UiMessage[], to?: number): { frames: Frame[]; messages: UiMessage[] } {
  return {
    frames: turn.frames.map(logged => logged.frame),
    messages: messages.slice(turn.from, to)
  };
}

function download(name: string, value: unknown): void {
  const url = URL.createObjectURL(new Blob([JSON.stringify(value, null, 2)], { type: "application/json" }));
  const link = document.createElement("a");

  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * The first place `live` and `server` differ, as a path under `path`; `null` when they agree.
 */
export function firstDifference(live: unknown, server: unknown, path: string): string | null {
  if (Object.is(live, server)) {
    return null;
  }

  if (Array.isArray(live) && Array.isArray(server)) {
    if (live.length !== server.length) {
      return `${path}.length (${live.length} here, ${server.length} on the server)`;
    }

    for (const [index, item] of live.entries()) {
      const found = firstDifference(item, server[index], `${path}[${index}]`);

      if (found !== null) {
        return found;
      }
    }

    return null;
  }

  if (isRecord(live) && isRecord(server)) {
    const keys = new Set([...Object.keys(live), ...Object.keys(server)]);

    for (const key of keys) {
      const found = firstDifference(live[key], server[key], `${path}.${key}`);

      if (found !== null) {
        return found;
      }
    }

    return null;
  }

  return path;
}

function shortened(text: string): string {
  return text.length > SUMMARY_CHARS ? `${text.slice(0, SUMMARY_CHARS)}…` : text;
}

// A row's one line: a delta run's text so far, or a frame's fields but its type.
function summaryOf(frames: LoggedFrame[]): string {
  const [first] = frames;

  if (first === undefined) {
    return "";
  }

  if (DELTAS.has(first.frame.type)) {
    const text = frames.map(logged => "delta" in logged.frame ? logged.frame.delta : "").join("");

    return `${text.length} chars · ${shortened(text)}`;
  }

  return Object.entries(first.frame)
    .filter(([key]) => key !== "type")
    .map(([key, value]) => `${key}=${shortened(typeof value === "string" ? value : JSON.stringify(value) ?? "")}`)
    .join(" ");
}

// The turn's frames as rows: a run of one stream's deltas is one row.
function rowsOf(frames: LoggedFrame[]): LoggedFrame[][] {
  const rows: LoggedFrame[][] = [];

  for (const logged of frames) {
    const row = rows.at(-1);
    const head = row?.[0]?.frame;
    const continues = head !== undefined
      && DELTAS.has(logged.frame.type)
      && head.type === logged.frame.type
      && "id" in head
      && "id" in logged.frame
      && head.id === logged.frame.id;

    if (row && continues) {
      row.push(logged);
    } else {
      rows.push([logged]);
    }
  }

  return rows;
}

function outcomeOf(turn: LoggedTurn): string {
  const finish = turn.frames.findLast(logged => logged.frame.type === "finish")?.frame;

  if (finish?.type === "finish") {
    return `finish: ${finish.reason}`;
  }

  return turn.end ? "ended without finish" : "streaming…";
}

function TurnLog({
  turn,
  number,
  to,
  open: initiallyOpen
}: { turn: LoggedTurn; number: number; to?: number; open: boolean }) {
  const client = useAssistant();
  const [open, setOpen] = useState(initiallyOpen);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());
  const start = turn.frames[0]?.at ?? 0;
  const last = turn.end?.at ?? turn.frames.at(-1)?.at ?? start;

  return (
    <div className="drawboy-devtools-turn">
      <Group gap={6} justify="space-between" wrap="nowrap">
        <UnstyledButton aria-expanded={open} className="drawboy-devtools-turn-head" onClick={() => setOpen(current => !current)}>
          <Text fw={600} size="xs">
            {`Turn ${number} · ${turn.frames.length} frames · ${last - start} ms · ${outcomeOf(turn)}`}
          </Text>
        </UnstyledButton>

        <Button
          size="compact-xs"
          variant="subtle"
          onClick={() => download(`drawboy-turn-${turn.sessionId ?? "new"}-${number}.json`, turnExport(turn, client.getState().messages, to))}
        >
          Export
        </Button>
      </Group>

      {open
        ? rowsOf(turn.frames).map((row, index) => {
            const [head] = row;

            if (head === undefined) {
              return null;
            }

            const shown = expanded.has(index);

            return (
              <div key={index} className="drawboy-devtools-row">
                <UnstyledButton
                  aria-expanded={shown}
                  className="drawboy-devtools-row-head"
                  onClick={() => setExpanded(current => {
                    const next = new Set(current);

                    if (!next.delete(index)) {
                      next.add(index);
                    }

                    return next;
                  })}
                >
                  <Group gap={6} wrap="nowrap">
                    <Text c="dimmed" className="drawboy-devtools-time" size="xs">
                      {`+${head.at - start}`}
                    </Text>

                    <Badge className="drawboy-devtools-kind" size="xs" variant="light">
                      {row.length > 1 ? `${head.frame.type} ×${row.length}` : head.frame.type}
                    </Badge>

                    <Text c="dimmed" className="drawboy-truncate" size="xs">
                      {summaryOf(row)}
                    </Text>
                  </Group>
                </UnstyledButton>

                {shown ? <JsonBlock maxHeight={240} value={row.length > 1 ? row.map(logged => logged.frame) : head.frame} /> : null}
              </div>
            );
          })
        : null}
    </div>
  );
}

function ParityLine({ parity }: { parity: Parity }) {
  switch (parity.state) {
    case "checking": {
      return <Text c="dimmed" size="xs">Reading the server's record…</Text>;
    }

    case "agrees": {
      return <Text c="teal" size="xs">{`In agreement with the server (${parity.count} messages).`}</Text>;
    }

    case "differs": {
      return <Text c="red" size="xs">{`Differs from the server at ${parity.path}.`}</Text>;
    }

    case "failed": {
      return <Text c="red" size="xs">{`Could not read the server's record: ${parity.message}`}</Text>;
    }
  }
}

/**
 * The frame log of the turns this view streams, with each turn's export and a check of the view
 * against the server's record. For developers: mount it beside the assistant in development.
 */
export function AssistantDevtools() {
  const client = useAssistant();
  const sessionId = useAssistantSelector(state => state.sessionId);
  const idle = useAssistantSelector(state => state.status === "idle");
  const [turns, setTurns] = useState<readonly LoggedTurn[]>([]);
  const [parity, setParity] = useState<Parity | null>(null);

  useEffect(() => client.subscribeFrames(entry => {
    const state = client.getState();
    // A turn's messages start at its user message: the view's last as the turn starts.
    const view = { sessionId: state.sessionId, from: Math.max(state.messages.length - 1, 0) };

    if (entry.kind === "frame") {
      // What streams outdates the last check.
      setParity(null);
    }

    setTurns(current => withEntry(current, entry, view));
  }), [client]);

  async function check(id: string) {
    setParity({ state: "checking" });

    try {
      const detail = await client.readSession(id);
      const path = firstDifference(client.getState().messages, detail.messages, "messages");

      setParity(path === null ? { state: "agrees", count: detail.messages.length } : { state: "differs", path });
    } catch (error) {
      setParity({ state: "failed", message: error instanceof Error ? error.message : String(error) });
    }
  }

  return (
    <Stack className="drawboy-devtools" gap="xs">
      <Group gap={6} justify="space-between" wrap="nowrap">
        <Text fw={600} size="sm">
          Frames
        </Text>

        <Group gap={6} wrap="nowrap">
          <Button
            disabled={!idle || sessionId === null || parity?.state === "checking"}
            size="compact-xs"
            variant="default"
            onClick={() => {
              if (sessionId !== null) {
                void check(sessionId);
              }
            }}
          >
            Check against server
          </Button>

          <Button
            size="compact-xs"
            variant="subtle"
            onClick={() => {
              setTurns([]);
              setParity(null);
            }}
          >
            Clear
          </Button>
        </Group>
      </Group>

      {parity ? <ParityLine parity={parity} /> : null}

      <ScrollArea className="drawboy-devtools-log">
        {turns.length === 0
          ? (
              <Text c="dimmed" size="xs">
                No turns yet.
              </Text>
            )
          : turns.map((turn, index) => (
              <TurnLog
                key={turn.id}
                number={turn.id}
                open={index === turns.length - 1}
                to={turns[index + 1]?.from}
                turn={turn}
              />
            )).toReversed()}
      </ScrollArea>
    </Stack>
  );
}
