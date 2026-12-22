// What is said of a call: the host's words for its tool, then the locale's for a tool of drawboy's,
// then what the call itself tells. Every phrase of a host's renders inside a boundary: one that
// throws says what a missing one would.

import type { ToolPart } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { Said, ToolCallProps, ToolFaces } from "./faces";
import type { AssistantLocale } from "./locales";

import { RenderBoundary } from "./boundary";
import { useAssistantLocale, useAssistantUi } from "./context";
import { faceMember, readOf } from "./faces";
import { IconBookmark, IconBookmarkOff, IconPackage, IconQuestion, IconTool } from "./icons";
import { underWay } from "./transcript-blocks";
import { useWaitingCard } from "./waiting-card";

const BUILTIN_ICONS: Record<string, ReactNode> = {
  ask_question: <IconQuestion />,
  load_tool_group: <IconPackage />,
  remember: <IconBookmark />,
  forget_memory: <IconBookmarkOff />
};

/**
 * The icon of a call's tool, whatever set and size it was drawn in.
 */
export function ToolIcon({ call }: { call: ToolPart }) {
  const ui = useAssistantUi();

  return (
    <span className="drawboy-tool-icon">
      {faceMember(call.name, "icon", ui) ?? BUILTIN_ICONS[call.name] ?? <IconTool />}
    </span>
  );
}

function hostLabel(call: ToolPart, faces: ToolFaces): string | undefined {
  const label = faceMember(call.name, "label", faces);

  return typeof label === "function" ? readOf<string | undefined>(call, label, undefined) : label;
}

/**
 * The act a call asks for, by name; `named` where the host is who named it.
 */
export function useToolLabel(call: ToolPart): { label: string; named: boolean } {
  const ui = useAssistantUi();
  const label = hostLabel(call, ui);

  return label === undefined
    ? { label: ui.locale.builtinTools[call.name]?.label ?? call.name, named: false }
    : { label, named: true };
}

// A phrase drawn from the call is called here, as a component: it may use hooks, and a throw lands
// in the boundary around it.
function Drawn({
  phrase,
  call,
  silence,
  children
}: {
  phrase: (props: ToolCallProps) => ReactNode;
  call: ToolPart;
  silence: ReactNode;
  children: (said: ReactNode) => ReactNode;
}) {
  const waiting = useWaitingCard(call);
  const said = phrase(waiting === undefined ? { call } : { call, waiting });

  return said === null || said === undefined || said === "" || said === false ? silence : children(said);
}

type PhraseMember = "description" | "doing" | "done" | "result" | "subject";

export interface ToolPhraseProps {
  call: ToolPart;
  /**
   * Which of the face's phrases.
   */
  member: PhraseMember;
  /**
   * What stands where the host gives none, or one that throws.
   */
  fallback?: ReactNode;
  /**
   * What stands where the host's says nothing.
   */
  silence?: ReactNode;
  /**
   * Draws what is said, only where something is.
   */
  children?: (said: ReactNode) => ReactNode;
}

function asSaid(said: ReactNode): ReactNode {
  return said;
}

/**
 * One phrase of the host's about a call.
 */
export function ToolPhrase({
  call,
  member,
  fallback = null,
  silence = null,
  children = asSaid
}: ToolPhraseProps) {
  const phrase: Said | undefined = faceMember(call.name, member, useAssistantUi());

  if (phrase === undefined) {
    return fallback;
  }

  return typeof phrase === "string"
    ? children(phrase)
    : (
        <RenderBoundary fallback={fallback} resetKey={call}>
          <Drawn call={call} phrase={phrase} silence={silence}>{children}</Drawn>
        </RenderBoundary>
      );
}

/**
 * The most salient argument, so a line says what it is about: an id-ish or name-ish field.
 */
function headlineArgument(input: unknown): string | null {
  if (typeof input !== "object" || input === null) {
    return null;
  }

  const fields = input as Record<string, unknown>;
  const values = ["title", "name", "key", "id", "path", "url"].map(field => fields[field]);
  const value = values.find(candidate => typeof candidate === "number" || (typeof candidate === "string" && candidate !== ""));

  return value === undefined ? null : String(value);
}

/**
 * What a call is about, beside its label.
 */
export function ToolSubject({ call }: { call: ToolPart }) {
  return <ToolPhrase call={call} fallback={headlineArgument(call.input)} member="subject" />;
}

// Whether the call did something its `done` can say: one that never ran did nothing.
function ran(call: ToolPart): boolean {
  return call.state === "output_available" || call.state === "output_error" || call.state === "output_unknown";
}

/**
 * What a call is doing, or did.
 */
export function ToolSaid({ call }: { call: ToolPart }) {
  const ui = useAssistantUi();
  const { label, named } = useToolLabel(call);
  // A host that named the tool said more than the kit does.
  const own = named ? undefined : ui.locale.builtinTools[call.name];

  if (underWay(call.state)) {
    const doing = own?.doing ?? ui.locale.callUnderWay(label);

    return <ToolPhrase call={call} fallback={doing} member="doing" silence={doing} />;
  }

  const bare = faceMember(call.name, "subject", ui) === undefined && headlineArgument(call.input) === null;
  const act = bare
    ? label
    : (
        <>
          {label}
          {" "}
          <ToolSubject call={call} />
        </>
      );
  const done = own?.done ?? act;

  return ran(call) ? <ToolPhrase call={call} fallback={done} member="done" silence={done} /> : act;
}

/**
 * What tells apart the calls that say the very same of themselves — those of one tool whose words
 * are fixed, which ended alike — so that a line naming several says it once; `null` for a call
 * whose words are its own.
 */
export function repetitionKey(call: ToolPart, faces: ToolFaces, locale: AssistantLocale): string | null {
  const done = faceMember(call.name, "done", faces);
  const fixed = typeof done === "string"
    || (done === undefined && faceMember(call.name, "label", faces) === undefined && locale.builtinTools[call.name] !== undefined);

  return ran(call) && fixed ? `${call.name}:${call.state}` : null;
}

function After({ children }: { children: ReactNode }) {
  const locale = useAssistantLocale();

  return (
    <span className="drawboy-tone-muted">
      {locale.resultSeparator}
      {children}
    </span>
  );
}

/**
 * What came of a call, after its words: its result, or how it ended where it did not succeed.
 */
export function ToolOutcome({ call }: { call: ToolPart }) {
  const locale = useAssistantLocale();

  if (underWay(call.state)) {
    return null;
  }

  return call.state === "output_available"
    ? <ToolPhrase call={call} member="result">{said => <After>{said}</After>}</ToolPhrase>
    : <After>{locale.toolStates[call.state]}</After>;
}

/**
 * How a call that did not succeed ended, set apart in a line that says several.
 */
export function ToolEnding({ call }: { call: ToolPart }) {
  const locale = useAssistantLocale();

  return underWay(call.state) || call.state === "output_available"
    ? null
    : <span className="drawboy-tone-muted">{locale.callEnding(locale.toolStates[call.state])}</span>;
}
