// One UiMessage rendered: user bubbles (text + image thumbs), assistant part stacks (reasoning
// / markdown text / tool cards / data / notices), and the compaction seam. Settled messages are
// memoized so per-token updates re-render only the streaming tail.

import type { AssistantPart, UiMessage } from "@coldsmirk/drawboy-core";

import { Alert, Group, Stack, Text } from "@mantine/core";
import { memo } from "react";

import { CompactionMarker } from "./compaction-marker";
import { useAssistantLocale, useAssistantUi } from "./context";
import { IconAlert, IconSparkles } from "./icons";
import { ImageThumb } from "./image-thumb";
import { Markdown } from "./markdown";
import { Reasoning } from "./reasoning";
import { Sources } from "./sources";
import { ToolCard } from "./tool-card";

function Part({ part, live }: { part: AssistantPart; live: boolean }) {
  const locale = useAssistantLocale();
  const { toolRenderers, dataRenderers } = useAssistantUi();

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
      const custom = toolRenderers[part.name];

      return custom ? <>{custom(part)}</> : <ToolCard part={part} />;
    }

    case "data": {
      const custom = dataRenderers[part.data_type];

      if (custom) {
        return <>{custom(part.payload)}</>;
      }

      // The one data convention the kit ships: `sources` renders as a source list; anything
      // else without a host renderer is invisible (host frames are host concerns).
      return part.data_type === "sources" ? <Sources payload={part.payload} /> : null;
    }

    case "error": {
      return (
        <Alert color="red" icon={<IconAlert size={16} />} p="xs" variant="light">
          <Text size="sm">{part.message}</Text>
        </Alert>
      );
    }

    case "notice": {
      return (
        <Alert color="yellow" icon={<IconAlert size={16} />} p="xs" variant="light">
          <Text size="sm">{locale.notices[part.code]}</Text>
        </Alert>
      );
    }

    default: {
      return null;
    }
  }
}

export interface MessageProps {
  message: UiMessage;
  /**
   * Whether this message is the streaming tail (drives live cues).
   */
  streaming: boolean;
}

function MessageView({ message, streaming }: MessageProps) {
  const locale = useAssistantLocale();

  if (message.role === "compaction") {
    return <CompactionMarker text={message.parts[0]?.text ?? ""} />;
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
                  {images.map((image, index) => <ImageThumb key={index} alt={`attachment ${index + 1}`} src={image.src} />)}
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

  // Assistant turns render flush — the right-aligned user bubbles already give the transcript
  // its rhythm; the live state shows at the text's growing edge.
  return (
    <Stack className="drawboy-assistant" gap="xs">
      {message.parts.map((part, index) => {
        const isTail = index === message.parts.length - 1;

        return (
          <Part
            key={part.type === "tool" ? part.tool_call_id : index}
            live={streaming && isTail}
            part={part}
          />
        );
      })}

      {/* An empty streaming reply shows the wait, so send never feels ignored. */}
      {streaming && message.parts.length === 0
        ? (
            <Group gap={8} wrap="nowrap">
              <IconSparkles className="drawboy-waiting-icon" size={16} />

              <Text className="drawboy-waiting-label" size="sm">
                {locale.waitingLabel}
              </Text>
            </Group>
          )
        : null}
    </Stack>
  );
}

// Settled messages never change during a stream; memo scopes per-token re-renders to the
// tail message.
export const Message = memo(MessageView);
