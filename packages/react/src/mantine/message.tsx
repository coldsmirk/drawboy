// One UiMessage rendered: what the user said, the assistant's blocks (prose, the activity line,
// calls in lines of their own, host data, why it stopped), and the compaction seam. Messages and parts are
// memoized — the reducer keeps untouched ones referentially stable, so a token re-renders only the
// part it grew — and every block renders inside a boundary: a renderer that throws degrades to a
// fallback instead of taking the panel down. Each block is a view-state scope of its own (its
// key), so the reader's choices inside it are kept apart from its siblings'.

import type { AssistantPart, DataPart, ToolPart, UiMessage } from "@coldsmirk/drawboy-core";

import type { DataRenderer } from "../context";
import type { TranscriptBlock } from "../transcript-blocks";

import { Group, Stack, Text } from "@mantine/core";
import { memo, useMemo } from "react";

import { denialReason } from "../answers";
import { RenderBoundary } from "../boundary";
import { useAssistantLocale, useAssistantSelector, useAssistantUi } from "../context";
import { faceMember } from "../faces";
import { shownMessage } from "../shown-message";
import { transcriptBlocks } from "../transcript-blocks";
import { ViewStateScope } from "../view-state";
import { useWaitingCard } from "../waiting-card";
import { Activity } from "./activity";
import { CallCard } from "./call-card";
import { CallLine } from "./call-line";
import { CompactionMarker } from "./compaction-marker";
import { ImageThumb } from "./image-thumb";
import { Markdown } from "./markdown";
import { Reasoning } from "./reasoning";
import { Sources } from "./sources";
import { TurnLine } from "./turn-line";
import { UserWords } from "./user-words";

// A host renderer, called as a component so a throw lands in the boundary around it.
function HostData({ render, part }: { render: DataRenderer; part: DataPart }) {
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

// A call in a place of its own: its card while it waits on the user, what the host draws of it or
// its line otherwise, and what the user said in declining it, as their own words.
function Call({ call }: { call: ToolPart }) {
  const waiting = useWaitingCard(call);
  const Drawn = faceMember(call.name, "render", useAssistantUi());
  const reason = denialReason(call);

  if (waiting !== undefined) {
    return <CallCard call={call} waiting={waiting} />;
  }

  return (
    <>
      {Drawn
        ? (
            <RenderBoundary fallback={<CallLine call={call} />} resetKey={call}>
              <Drawn call={call} />
            </RenderBoundary>
          )
        : <CallLine call={call} />}

      {reason === null ? null : <UserWords text={[reason]} />}
    </>
  );
}

function PartView({ part, live }: MessagePartProps) {
  const { dataRenderers } = useAssistantUi();

  switch (part.type) {
    case "reasoning": {
      return <Reasoning live={live} text={part.text} />;
    }

    case "text": {
      return <Markdown live={live} text={part.text} />;
    }

    case "tool": {
      return <Call call={part} />;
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
      return <TurnLine part={part} />;
    }

    case "notice": {
      return <TurnLine part={part} />;
    }

    case "step_start": {
      // Round boundaries carry no ink of their own — the parts they separate do.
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

function Block({ block, live }: { block: TranscriptBlock; live: boolean }) {
  return block.kind === "part"
    ? <MessagePart live={live} part={block.part} />
    : (
        <RenderBoundary fallback={<PartFailed />} resetKey={block.steps.at(-1)?.part}>
          <Activity live={live} steps={block.steps} />
        </RenderBoundary>
      );
}

export interface MessageProps {
  message: UiMessage;
  /**
   * The message is the streaming tail (drives live cues).
   */
  live: boolean;
}

function MessageView({ message: written, live }: MessageProps) {
  const ui = useAssistantUi();
  const message = useMemo(() => shownMessage(written, ui), [written, ui]);
  // A turn parked on the user is not being written: its card is theirs to read now.
  const parked = useAssistantSelector(state => state.pendingInteraction !== null);

  if (message.role === "compaction") {
    return <CompactionMarker memo={message.memo} mode={message.mode} />;
  }

  if (message.role === "user") {
    const images = message.parts.filter(part => part.type === "image");
    const texts = message.parts.filter(part => part.type === "text").map(part => part.text);

    return (
      <UserWords text={texts}>
        {images.length > 0
          ? (
              <Group gap={6} justify="flex-end" mb={texts.length > 0 ? 6 : 0}>
                {images.map((image, index) => <ImageThumb key={index} alt={ui.locale.attachmentAlt(index + 1)} src={image.src} />)}
              </Group>
            )
          : null}
      </UserWords>
    );
  }

  const blocks = transcriptBlocks(message.parts, ui);
  const latest = message.parts.at(-1);

  // Assistant turns render flush — the right-aligned user bubbles already give the transcript
  // its rhythm. A message being written is busy, so assistive technology announces it once it settles
  // rather than token by token.
  return (
    <Stack aria-busy={(live && !parked) || undefined} className="drawboy-assistant" gap="sm">
      {blocks.map((block, index) => (
        <ViewStateScope key={block.key} id={block.key}>
          <Block
            block={block}
            live={live && (block.kind === "activity" ? index === blocks.length - 1 : block.part === latest)}
          />
        </ViewStateScope>
      ))}
    </Stack>
  );
}

/**
 * One message. Memoized: settled messages never change during a stream, so per-token
 * re-renders stay on the tail.
 */
export const Message = memo(MessageView);
