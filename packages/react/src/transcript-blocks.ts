// How an assistant message's parts stand in the transcript. A run of calls folded together, with
// the reasoning between them, is one block — the activity; everything that stands by itself —
// prose, a call in a line of its own, what a host draws, why the turn stopped — is a block too, and
// ends the run before it. What draws nothing (a round's boundary, blank prose, a call or a reasoning
// the host hides, data nobody renders) is no block and ends nothing, and a call waiting its turn
// behind another is none yet: calls run in order.

import type { AssistantPart, ToolPart, ToolState } from "@coldsmirk/drawboy-core";

import type { AssistantUiConfig } from "./context";

import { displayOf } from "./faces";
import { FENCE_LINE } from "./fence-line";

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
 * What decides where a part stands: the provider's configuration has it.
 */
export type TranscriptFaces = Pick<AssistantUiConfig, "dataRenderers" | "defaultTool" | "showReasoning" | "tools">;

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

function drawsNothing(part: AssistantPart, faces: TranscriptFaces): boolean {
  switch (part.type) {
    case "step_start": {
      return true;
    }

    case "data": {
      return part.data_type !== "sources" && faces.dataRenderers[part.data_type] === undefined;
    }

    case "tool": {
      return displayOf(part, faces) === "hidden";
    }

    case "reasoning": {
      return !faces.showReasoning || part.text.trim() === "";
    }

    case "text": {
      return part.text.trim() === "";
    }

    default: {
      return false;
    }
  }
}

function isStep(part: AssistantPart, faces: TranscriptFaces): part is ToolPart | ReasoningPart {
  return part.type === "reasoning" || (part.type === "tool" && displayOf(part, faces) === "grouped");
}

/**
 * The blocks a message's parts draw, in order.
 */
export function transcriptBlocks(parts: AssistantPart[], faces: TranscriptFaces): TranscriptBlock[] {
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
    if (part.type === "tool" && underWay(part.state)) {
      if (running) {
        continue;
      }

      running = true;
    }

    if (drawsNothing(part, faces)) {
      continue;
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

/**
 * Whether a reply being written is at something none of its blocks shows: nothing drawn yet, a
 * round just opened, the line that opens a fence, or a call or a reasoning the host hides. The view
 * then says that it works, and not at what. The activity it ends on, and a call under way in a line
 * of its own, say so themselves.
 */
export function worksUnseen(parts: AssistantPart[], faces: TranscriptFaces): boolean {
  const last = transcriptBlocks(parts, faces).at(-1);

  if (last === undefined) {
    return true;
  }

  if (last.kind === "activity") {
    return false;
  }

  switch (last.part.type) {
    case "tool": {
      return !underWay(last.part.state);
    }

    case "data": {
      return true;
    }

    case "text": {
      return last.part !== parts.at(-1) || FENCE_LINE.test(last.part.text.trimStart());
    }

    default: {
      return last.part !== parts.at(-1);
    }
  }
}
