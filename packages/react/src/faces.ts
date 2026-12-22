// What a host says of the tools it has, and how it is resolved: the tool's own face, then the
// host's default, member by member. What the kit says where neither does is said where it is drawn.

import type { AnswerOutcome, Interaction, InteractionAnswer, ToolPart } from "@coldsmirk/drawboy-core";
import type { ComponentType, ReactNode } from "react";

/**
 * The card a call waits behind, as whoever draws it has it.
 */
export interface WaitingCard {
  interaction: Interaction;
  /**
   * An answer is on its way: draw the card inert.
   */
  answering: boolean;
  /**
   * Answers this card, and no other. After `"failed"` it can be answered again.
   */
  answer: (answer: InteractionAnswer) => Promise<AnswerOutcome>;
}

/**
 * What whoever draws a call, or says a word of it, is given: the call and, while it waits on the
 * user, its card.
 */
export interface ToolCallProps {
  call: ToolPart;
  waiting?: WaitingCard;
}

/**
 * The same, for what stands in the place of the waiting card.
 */
export type ToolCardProps = Required<ToolCallProps>;

/**
 * A few words about a call: fixed ones, or drawn from the call. The function is rendered as a
 * component, so it may use hooks (look a record up); `null` says nothing.
 */
export type Said = string | ((props: ToolCallProps) => ReactNode);

/**
 * Where a call stands in the transcript: in the one line a run of calls is folded into, in a line
 * of its own, or nowhere.
 */
export type ToolDisplay = "grouped" | "hidden" | "standalone";

/**
 * How a tool's calls are drawn and spoken of. Every member is optional, and one left out is the
 * {@link AssistantProviderProps.defaultTool}'s, then the kit's own.
 *
 * A run of calls is folded into one line: what each is `doing` or has `done`, and the `result` of a
 * lone one. A line of its own names the act by its `label` and its `subject`, and says how it came
 * out. A call that asked the user — an approval, a question — always has one.
 *
 * Give components a stable identity (declared outside what renders the provider): one made anew is
 * mounted anew, and what the user typed into it is gone.
 */
export interface ToolFace {
  /**
   * The act, as the host's own buttons name it: on the approval card, on its button, on the call's
   * line. Read from the call where one tool stands for several acts (its `input` is `null` while the
   * model still writes it). Left out: the locale's name for a tool of drawboy's, then the wire name.
   */
  label?: string | ((call: ToolPart) => string);
  /**
   * The act's icon, from any set: its size and color are normalized.
   */
  icon?: ReactNode;
  /**
   * What the call is about, beside the label: the record it reads or changes, as the host's UI names
   * it. Left out: the argument that most looks like a name or an id.
   */
  subject?: Said;
  /**
   * What the call is doing: "Searching notes". Left out, or saying nothing: the label, under way.
   */
  doing?: Said;
  /**
   * What the call did: "Searched notes". Left out, or saying nothing: the label and the subject. To
   * leave a call unsaid, give it `display: "hidden"`.
   */
  done?: Said;
  /**
   * What came of a call that succeeded, in a word or two: "3 found".
   */
  result?: Said;
  /**
   * The line beneath the call's, however it ended: what it went by, why it failed. The kit never
   * shows a call's `error` by itself: it was written for the model.
   */
  description?: Said;
  /**
   * The body of the approval card, and what the call's line opens onto. Left out: an approval's
   * arguments by name, the answers to a question; the line of any other call opens onto nothing.
   */
  detail?: ComponentType<ToolCallProps>;
  /**
   * Draws the call whole, in a place of its own. While the call waits on the user, its card stands
   * there instead.
   */
  render?: ComponentType<ToolCallProps>;
  /**
   * Stands in the place of the waiting card. A tool may show both kinds: read
   * `waiting.interaction.kind`.
   */
  card?: ComponentType<ToolCardProps>;
  /**
   * Where the call stands (`"grouped"` where it is left out), decided by the call where it is a
   * function: a success left out, its failure told. Nothing hides a call that asked the user.
   */
  display?: ToolDisplay | ((call: ToolPart) => ToolDisplay);
}

/**
 * The faces a host gives: by wire name, and for every tool they leave out.
 */
export interface ToolFaces {
  tools: Record<string, ToolFace>;
  defaultTool: ToolFace;
}

/**
 * One member of the face of the tool named `name`: its own, or the default's.
 */
export function faceMember<K extends keyof ToolFace>(name: string, member: K, { tools, defaultTool }: ToolFaces): ToolFace[K] {
  return tools[name]?.[member] ?? defaultTool[member];
}

/**
 * What a host's function reads of a call, `fallback` where it throws.
 */
export function readOf<T>(call: ToolPart, read: (call: ToolPart) => T, fallback: T): T {
  try {
    return read(call);
  } catch {
    return fallback;
  }
}

/**
 * Where a call stands. A tool that draws itself is seen though the default hides the rest.
 */
export function displayOf(call: ToolPart, faces: ToolFaces): ToolDisplay {
  if (call.interactions !== undefined) {
    return "standalone";
  }

  const own = faces.tools[call.name];
  const asked = own?.display ?? (own?.render === undefined ? faces.defaultTool.display : "standalone") ?? "grouped";
  const display = typeof asked === "function" ? readOf(call, asked, "grouped") : asked;

  return display === "grouped" && faceMember(call.name, "render", faces) !== undefined ? "standalone" : display;
}
