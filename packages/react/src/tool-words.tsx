// What a call says of itself, resolved from the host's face for its tool, then the locale's words
// for a built-in one, then the call. Every phrase of a host's renders inside a boundary: one that
// throws says what a missing one would.

import type { ReactNode } from "react";

import type { ToolFace, ToolPartView, ToolPhrase } from "./context";
import type { AssistantLocale } from "./locales";

import { RenderBoundary } from "./boundary";
import { useAssistantLocale, useAssistantUi } from "./context";
import { IconBookmark, IconBookmarkOff, IconPackage, IconQuestion, IconTool } from "./icons";
import { underWay } from "./transcript-blocks";

const BUILTIN_ICONS: Record<string, ReactNode> = {
  ask_question: <IconQuestion />,
  load_tool_group: <IconPackage />,
  remember: <IconBookmark />,
  forget_memory: <IconBookmarkOff />
};

/**
 * A tool's icon, whatever set and size it was drawn in.
 */
export function ToolIcon({ name }: { name: string }) {
  const { tools } = useAssistantUi();

  return (
    <span className="drawboy-tool-icon">
      {tools[name]?.icon ?? BUILTIN_ICONS[name] ?? <IconTool />}
    </span>
  );
}

function hostLabel(face: ToolFace | undefined, input: unknown): string | undefined {
  if (typeof face?.label !== "function") {
    return face?.label;
  }

  try {
    return face.label(input);
  } catch {
    return undefined;
  }
}

/**
 * The act a call asks for, by name.
 */
export function useToolLabel(name: string, input: unknown): string {
  const { tools, locale } = useAssistantUi();

  return hostLabel(tools[name], input) ?? locale.builtinTools[name]?.label ?? name;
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
export function ToolSubject({ name, input }: { name: string; input: unknown }) {
  const { tools } = useAssistantUi();
  const Subject = tools[name]?.subject;

  return Subject
    ? (
        <RenderBoundary fallback={null} resetKey={input}>
          <Subject input={input} />
        </RenderBoundary>
      )
    : headlineArgument(input);
}

// A phrase that draws from the call is called here, as a component: it may use hooks, and a throw
// lands in the boundary around it.
function Drawn({
  phrase,
  part,
  silence,
  children
}: {
  phrase: (part: ToolPartView) => ReactNode;
  part: ToolPartView;
  silence: ReactNode;
  children: (said: ReactNode) => ReactNode;
}) {
  const said = phrase(part);

  return said === null || said === undefined || said === "" || said === false ? silence : children(said);
}

/**
 * One phrase of a face, `children` drawing what it says; `silence` where it says nothing.
 */
export function Phrase({
  phrase,
  part,
  fallback = null,
  silence = null,
  children = said => said
}: {
  phrase: ToolPhrase | undefined;
  part: ToolPartView;
  fallback?: ReactNode;
  silence?: ReactNode;
  children?: (said: ReactNode) => ReactNode;
}) {
  if (phrase === undefined) {
    return fallback;
  }

  return typeof phrase === "string"
    ? children(phrase)
    : (
        <RenderBoundary fallback={fallback} resetKey={part}>
          <Drawn part={part} phrase={phrase} silence={silence}>{children}</Drawn>
        </RenderBoundary>
      );
}

// Whether the call did something its `done` can say: one that never ran did nothing.
function ran(part: ToolPartView): boolean {
  return part.state === "output_available" || part.state === "output_error" || part.state === "output_unknown";
}

/**
 * What a call is doing, or did.
 */
export function ToolSaid({ part }: { part: ToolPartView }) {
  const { tools, locale } = useAssistantUi();
  const label = useToolLabel(part.name, part.input);
  const builtin = locale.builtinTools[part.name];
  const face = tools[part.name];
  // A host that named the tool said more than the kit does.
  const own = face?.label === undefined ? builtin : undefined;

  if (underWay(part.state)) {
    return <Phrase fallback={own?.doing ?? locale.callUnderWay(label)} part={part} phrase={face?.doing} />;
  }

  const named = face?.subject === undefined && headlineArgument(part.input) === null
    ? label
    : (
        <>
          {label}
          {" "}
          <ToolSubject input={part.input} name={part.name} />
        </>
      );

  // A host may leave a call that succeeded unsaid, never one that did not.
  return ran(part)
    ? <Phrase fallback={own?.done ?? named} part={part} phrase={face?.done} silence={part.state === "output_available" ? null : named} />
    : named;
}

/**
 * What tells apart the calls that say the very same of themselves — those of one tool whose words
 * are fixed, which ended alike — so that a line naming several says it once; `null` for a call
 * whose words are its own.
 */
export function repetitionKey(part: ToolPartView, tools: Record<string, ToolFace>, locale: AssistantLocale): string | null {
  const face = tools[part.name];
  const fixed = typeof face?.done === "string" || (face?.done === undefined && face?.label === undefined && locale.builtinTools[part.name] !== undefined);

  return ran(part) && fixed ? `${part.name}:${part.state}` : null;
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
export function ToolOutcome({ part }: { part: ToolPartView }) {
  const { tools } = useAssistantUi();
  const locale = useAssistantLocale();

  if (underWay(part.state)) {
    return null;
  }

  return part.state === "output_available"
    ? <Phrase part={part} phrase={tools[part.name]?.result}>{said => <After>{said}</After>}</Phrase>
    : <After>{locale.toolStates[part.state]}</After>;
}

/**
 * How a call that did not succeed ended, set apart in a line that says several.
 */
export function ToolEnding({ part }: { part: ToolPartView }) {
  const locale = useAssistantLocale();

  return underWay(part.state) || part.state === "output_available"
    ? null
    : <span className="drawboy-tone-muted">{locale.callEnding(locale.toolStates[part.state])}</span>;
}
