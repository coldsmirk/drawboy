// One tool invocation as a compact, expandable card: a status icon, the (host-labelled) action
// name, the most salient argument, and the state badge — with input and output behind the
// disclosure (mounted only while open: a collapsed card costs nothing per token). Compound
// anatomy: <ToolCard> is composed from Header/Input/Output, each exported for hosts building
// their own tool faces.

import type { ToolState } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { ToolPartView } from "./context";

import { Collapse, Group, Loader, Stack, Text, UnstyledButton } from "@mantine/core";
import clsx from "clsx";
import { useId } from "react";

import { RenderBoundary } from "./boundary";
import { JsonBlock, SummaryBlock } from "./code-block";
import { useAssistantLocale, useAssistantUi } from "./context";
import {
  IconAlert,
  IconBookmark,
  IconBookmarkOff,
  IconChevronDown,
  IconCircleCheck,
  IconCircleMinus,
  IconPackage,
  IconQuestion,
  IconShield,
  IconTool,
  IconX
} from "./icons";
import { useViewState, ViewStateScope } from "./view-state";

/**
 * Identity icons for the kit's built-in tools — the fallback when the host's registry has no
 * `icon` for the name; anything else falls back to the generic tool glyph.
 */
const BUILTIN_TOOL_ICONS: Record<string, ReactNode> = {
  ask_question: <IconQuestion />,
  load_tool_group: <IconPackage />,
  remember: <IconBookmark />,
  forget_memory: <IconBookmarkOff />
};

const STATE_TONE: Record<ToolState, string> = {
  input_streaming: "running",
  input_available: "running",
  approval_requested: "waiting",
  approval_responded: "running",
  output_available: "ok",
  output_error: "failed",
  output_denied: "denied",
  interrupted: "muted"
};

function StateIcon({ state }: { state: ToolState }) {
  switch (state) {
    case "input_streaming": {
      return <Loader size={14} />;
    }

    case "input_available": {
      return <Loader size={14} />;
    }

    case "approval_responded": {
      return <Loader size={14} />;
    }

    case "approval_requested": {
      return <IconShield className="drawboy-tone-waiting" size={15} />;
    }

    case "output_available": {
      return <IconCircleCheck className="drawboy-tone-ok" size={15} />;
    }

    case "output_error": {
      return <IconAlert className="drawboy-tone-failed" size={15} />;
    }

    case "output_denied": {
      return <IconX className="drawboy-tone-denied" size={15} />;
    }

    default: {
      return <IconCircleMinus className="drawboy-tone-muted" size={15} />;
    }
  }
}

/**
 * The most salient argument, surfaced onto the card header so a transcript scans without
 * expanding: an id-ish or name-ish string field.
 */
function headlineArg(input: unknown): string | null {
  if (typeof input !== "object" || input === null) {
    return null;
  }

  const record = input as Record<string, unknown>;

  for (const field of ["key", "id", "name", "title", "path", "url"]) {
    const value = record[field];

    if (typeof value === "string" && value !== "") {
      return value;
    }

    if (typeof value === "number") {
      return String(value);
    }
  }

  return null;
}

export interface ToolCardHeaderProps {
  part: ToolPartView;
  expanded: boolean;
  onToggle: () => void;
  /**
   * The id of the region the header discloses.
   */
  controls?: string;
}

export function ToolCardHeader({
  part,
  expanded,
  onToggle,
  controls
}: ToolCardHeaderProps) {
  const locale = useAssistantLocale();
  const { tools } = useAssistantUi();
  const face = tools[part.name];
  const Subject = face?.subject;
  const headline = Subject ? null : headlineArg(part.input);
  const tone = STATE_TONE[part.state];

  return (
    <UnstyledButton
      aria-controls={controls}
      aria-expanded={expanded}
      className="drawboy-tool-header"
      onClick={onToggle}
    >
      <Group gap="xs" wrap="nowrap">
        <span className="drawboy-tool-icon">
          {face?.icon ?? BUILTIN_TOOL_ICONS[part.name] ?? <IconTool />}
        </span>

        <Group className="drawboy-tool-title" gap={6} wrap="nowrap">
          <Text className="drawboy-shrink0" size="sm">
            {face?.label ?? locale.builtinToolLabels[part.name] ?? part.name}
          </Text>

          {Subject
            ? (
                <Text c="dimmed" className="drawboy-truncate" component="span" size="xs">
                  <RenderBoundary fallback={null} resetKey={part.input}>
                    <Subject input={part.input} />
                  </RenderBoundary>
                </Text>
              )
            : headline
              ? (
                  <Text c="dimmed" className="drawboy-mono drawboy-truncate" size="xs">
                    {headline}
                  </Text>
                )
              : null}
        </Group>

        <Group className="drawboy-shrink0" gap={6} wrap="nowrap">
          <StateIcon state={part.state} />

          <Text className={clsx("drawboy-nowrap", `drawboy-tone-${tone}`)} size="xs">
            {locale.toolStates[part.state]}
          </Text>

          <IconChevronDown
            size={14}
            className={clsx(
              "drawboy-chevron drawboy-tone-muted",
              expanded && "drawboy-chevron-flip"
            )}
          />
        </Group>
      </Group>
    </UnstyledButton>
  );
}

export function ToolCardInput({ part }: { part: ToolPartView }) {
  const locale = useAssistantLocale();

  return (
    <Stack gap={4}>
      <Group gap={6}>
        <Text c="dimmed" size="xs">
          {locale.toolInput}
        </Text>

        <Text c="dimmed" className="drawboy-mono" size="xs">
          {part.name}
        </Text>
      </Group>

      <ViewStateScope id="input">
        <JsonBlock maxHeight={160} value={part.input} />
      </ViewStateScope>
    </Stack>
  );
}

export function ToolCardOutput({ part }: { part: ToolPartView }) {
  const locale = useAssistantLocale();

  if (part.summary === undefined) {
    return null;
  }

  return (
    <Stack gap={4}>
      <Text c="dimmed" size="xs">
        {locale.toolOutput}
      </Text>

      <ViewStateScope id="output">
        <SummaryBlock summary={part.summary} />
      </ViewStateScope>
    </Stack>
  );
}

/**
 * The formed card. Hosts replacing one tool's face wholesale register a `render` in their
 * `tools` entry instead.
 */
export function ToolCard({ part, children }: { part: ToolPartView; children?: ReactNode }) {
  const [expanded, setExpanded] = useViewState("tool-card", false);
  const bodyId = useId();

  return (
    <div className="drawboy-tool-card" data-state={part.state}>
      <ToolCardHeader controls={bodyId} expanded={expanded} part={part} onToggle={() => setExpanded(open => !open)} />

      <Collapse expanded={expanded} id={bodyId} keepMounted={false}>
        <Stack className="drawboy-tool-body" gap="xs" p="xs">
          {children ?? (
            <>
              <ToolCardInput part={part} />
              <ToolCardOutput part={part} />
            </>
          )}
        </Stack>
      </Collapse>
    </div>
  );
}
