// How an assistant message's parts stand in the transcript. A run of calls that ask nothing of the
// user, with the reasoning between them, is one block — the activity line; everything the user
// reads or answers — prose, a call that asked, what a host draws, why the turn stopped — is a block
// of its own, and ends the run before it. What draws nothing (a round's boundary, blank prose, data
// nobody renders) is no block and ends nothing, and a call waiting its turn behind another is none
// yet: calls run in order.

import type { AssistantPart, ToolState } from "@coldsmirk/drawboy-core";

import type { AssistantUiConfig } from "./context";

export type ToolPart = Extract<AssistantPart, { type: "tool" }>;
export type ReasoningPart = Extract<AssistantPart, { type: "reasoning" }>;

/**
 * One step of an activity: a call, or the reasoning before it.
 */
export interface ActivityStep {
  key: string;
  part: ToolPart | ReasoningPart;
}

/**
 * One thing the transcript draws, under a key stable while the message grows.
 */
export type TranscriptBlock
  = | { kind: "part"; key: string; part: AssistantPart }
    | { kind: "activity"; key: string; steps: ActivityStep[] };

/**
 * What decides whether a part is drawn in a place of its own.
 */
export type BlockFaces = Pick<AssistantUiConfig, "dataRenderers" | "tools">;

const UNDER_WAY: ReadonlySet<ToolState> = new Set(["input_streaming", "input_available", "approval_requested", "approval_responded"]);

/**
 * Whether a call has yet to come to its end.
 */
export function underWay(state: ToolState): boolean {
  return UNDER_WAY.has(state);
}

// Part keys stable under insertion: a data part lands after its call, so positions shift; a
// part's kind, its call, and its occurrence among its like do not.
function partKeys(parts: AssistantPart[]): string[] {
  const seen = new Map<string, number>();

  return parts.map(part => {
    const identity = part.type === "tool" || part.type === "data"
      ? `${part.type}:${part.tool_call_id}`
      : part.type;
    const occurrence = seen.get(identity) ?? 0;

    seen.set(identity, occurrence + 1);

    return `${identity}:${occurrence}`;
  });
}

function drawsNothing(part: AssistantPart, { dataRenderers }: BlockFaces): boolean {
  switch (part.type) {
    case "step_start": {
      return true;
    }

    case "data": {
      return part.data_type !== "sources" && dataRenderers[part.data_type] === undefined;
    }

    default: {
      // Prose and reasoning, blank until their first words.
      return "text" in part && part.text.trim() === "";
    }
  }
}

function isStep(part: AssistantPart, { tools }: BlockFaces): part is ToolPart | ReasoningPart {
  return part.type === "reasoning"
    || (part.type === "tool" && part.asked === undefined && tools[part.name]?.render === undefined);
}

/**
 * The blocks a message's parts draw, in order.
 */
export function blocksOf(parts: AssistantPart[], faces: BlockFaces): TranscriptBlock[] {
  const keys = partKeys(parts);
  const blocks: TranscriptBlock[] = [];
  let run: ActivityStep[] = [];
  let running = false;

  // Reasoning alone is no activity: it stands as itself.
  function endRun(): void {
    const [first] = run;

    if (first !== undefined && run.some(step => step.part.type === "tool")) {
      blocks.push({
        kind: "activity",
        key: `activity:${first.key}`,
        steps: run
      });
    } else {
      blocks.push(...run.map(step => {
        return { kind: "part" as const, ...step };
      }));
    }

    run = [];
  }

  for (const [index, part] of parts.entries()) {
    if (drawsNothing(part, faces)) {
      continue;
    }

    if (part.type === "tool" && underWay(part.state)) {
      if (running) {
        continue;
      }

      running = true;
    }

    const step = { key: keys[index]!, part };

    if (isStep(part, faces)) {
      run.push({ ...step, part });
    } else {
      endRun();
      blocks.push({ kind: "part", ...step });
    }
  }

  endRun();

  return blocks;
}
