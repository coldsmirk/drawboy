// One UiMessage rendered: user bubbles (text + image thumbs), assistant part stacks (reasoning /
// markdown text / tool cards / data / notices / errors), and the compaction seam. Messages and
// parts are memoized — the reducer keeps untouched ones referentially stable, so a token
// re-renders only the part it grew — and every part renders inside a boundary: a renderer that
// throws degrades to a fallback instead of taking the panel down. Each part is a view-state
// scope of its own (its key), so the reader's choices inside it are kept apart from its
// siblings'.

import type { AssistantPart, UiMessage } from "@coldsmirk/drawboy-core";

import type { DataPartView, DataRenderer, ToolPartView, ToolRenderer } from "./context";

import { Alert, Group, Stack, Text } from "@mantine/core";
import { memo } from "react";

import { RenderBoundary } from "./boundary";
import { CompactionMarker } from "./compaction-marker";
import { useAssistantLocale, useAssistantUi } from "./context";
import { IconAlert } from "./icons";
import { ImageThumb } from "./image-thumb";
import { Markdown } from "./markdown";
import { Reasoning } from "./reasoning";
import { Sources } from "./sources";
import { ToolCard } from "./tool-card";
import { ViewStateScope } from "./view-state";

// A host renderer, called as a component so a throw lands in the boundary around it.
function HostTool({ render, part }: { render: ToolRenderer; part: ToolPartView }) {
  return render(part);
}

function HostData({ render, part }: { render: DataRenderer; part: DataPartView }) {
  return render(part);
}

function PartFailed() {
  const locale = useAssistantLocale();

  return (
    <Text c="dimmed" fs="italic" size="xs">
      {locale.partFailed}
    </Text>
  );
}

function PartView({ part, live }: MessagePartProps) {
  const locale = useAssistantLocale();
  const { tools, dataRenderers } = useAssistantUi();

  switch (part.type) {
    case "step_start": {
      // Round boundaries carry no ink of their own — the parts they separate do.
      return null;
    }

    case "reasoning": {
      return <Reasoning live={live} text={part.text} />;
    }

    case "text": {
      return <Markdown live={live} text={part.text} />;
    }

    case "tool": {
      const render = tools[part.name]?.render;

      // A host face that throws falls back to the default card.
      return render
        ? (
            <RenderBoundary fallback={<ToolCard part={part} />} resetKey={part}>
              <HostTool part={part} render={render} />
            </RenderBoundary>
          )
        : <ToolCard part={part} />;
    }

    case "data": {
      const render = dataRenderers[part.data_type];

      if (render) {
        return <HostData part={part} render={render} />;
      }

      // The one data convention the kit ships: `sources` renders as a source list; anything
      // else without a host renderer is invisible (host data is a host concern).
      return part.data_type === "sources" ? <Sources payload={part.payload} /> : null;
    }

    case "error": {
      // A provider failure speaks the UI's language by its class; any other failure (a commit
      // that could not land) keeps the server's own message, in the host's language.
      const text = (locale.failureClasses as Partial<Record<string, string>>)[part.code] ?? part.message;

      // A record in the transcript, not an alarm: `role="alert"` would re-announce it whenever
      // the message remounts (the live tail announces it once, as it arrives).
      return (
        <Alert
          color="red"
          data-code={part.code}
          icon={<IconAlert size={16} />}
          p="xs"
          role="note"
          variant="light"
        >
          <Text size="sm">{text}</Text>
        </Alert>
      );
    }

    case "notice": {
      const text = (locale.notices as Partial<Record<string, string>>)[part.code] ?? locale.unknownNotice(part.code);

      return (
        <Alert
          color="yellow"
          data-code={part.code}
          icon={<IconAlert size={16} />}
          p="xs"
          role="note"
          variant="light"
        >
          <Text size="sm">{text}</Text>
        </Alert>
      );
    }

    default: {
      return null;
    }
  }
}

export interface MessagePartProps {
  part: AssistantPart;
  /**
   * The part is the streaming tail (drives live cues).
   */
  live: boolean;
}

/**
 * One assistant part, isolated: a part that fails to render shows a quiet note instead.
 */
export const MessagePart = memo(({ part, live }: MessagePartProps) => (
  <RenderBoundary fallback={<PartFailed />} resetKey={part}>
    <PartView live={live} part={part} />
  </RenderBoundary>
));

MessagePart.displayName = "MessagePart";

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

export interface MessageProps {
  message: UiMessage;
  /**
   * The message is the streaming tail (drives live cues).
   */
  live: boolean;
}

function MessageView({ message, live }: MessageProps) {
  const locale = useAssistantLocale();

  if (message.role === "compaction") {
    return <CompactionMarker memo={message.memo} mode={message.mode} />;
  }

  if (message.role === "user") {
    const images = message.parts.filter(part => part.type === "image");
    const texts = message.parts.filter(part => part.type === "text");

    return (
      <div className="drawboy-user-row">
        <div className="drawboy-user-bubble">
          {images.length > 0
            ? (
                <Group gap={6} justify="flex-end" mb={texts.length > 0 ? 6 : 0}>
                  {images.map((image, index) => <ImageThumb key={index} alt={locale.attachmentAlt(index + 1)} src={image.src} />)}
                </Group>
              )
            : null}

          {texts.map((part, index) => (
            <Text key={index} className="drawboy-user-text" size="sm">
              {part.text}
            </Text>
          ))}
        </div>
      </div>
    );
  }

  const keys = partKeys(message.parts);

  // Assistant turns render flush — the right-aligned user bubbles already give the transcript
  // its rhythm; the live state shows at the text's growing edge. A streaming message is busy,
  // so assistive technology announces it once it settles rather than token by token.
  return (
    <Stack aria-busy={live || undefined} className="drawboy-assistant" gap="xs">
      {message.parts.map((part, index) => {
        const key = keys[index]!;

        return (
          <ViewStateScope key={key} id={key}>
            <MessagePart live={live && index === message.parts.length - 1} part={part} />
          </ViewStateScope>
        );
      })}
    </Stack>
  );
}

/**
 * One message. Memoized: settled messages never change during a stream, so per-token
 * re-renders stay on the tail.
 */
export const Message = memo(MessageView);
