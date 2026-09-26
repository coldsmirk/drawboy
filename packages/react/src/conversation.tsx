// The transcript viewport: a Mantine ScrollArea that follows the transcript's growth while the
// reader is pinned to the bottom — streamed tokens and asynchronous growth alike (a diagram
// rendering, an image loading) — so scrolling up to re-read never fights the incoming tokens,
// plus a floating jump-back button once the follow is dropped (scrolling near the bottom, by
// button or by hand, restores it).

import type { ToolState, UiMessage } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { ActionIcon, Group, Loader, ScrollArea, Text, Tooltip } from "@mantine/core";
import { Fragment, useEffect, useRef, useState } from "react";

import { Actions } from "./actions";
import { useAssistantLocale, useAssistantSelector } from "./context";
import { IconArrowDown } from "./icons";
import { Message } from "./message";
import { Shimmer } from "./shimmer";

/**
 * How close to the bottom still counts as pinned (px).
 */
const PIN_THRESHOLD = 48;

export function Conversation({ children }: { children?: ReactNode }) {
  const locale = useAssistantLocale();
  const sessionId = useAssistantSelector(state => state.sessionId);
  const hasMessages = useAssistantSelector(state => state.messages.length > 0);
  const viewport = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  // The follow decision reads the ref (the observer's callback outlives renders); the state
  // drives the jump button.
  const pinnedRef = useRef(true);
  const [pinned, setPinned] = useState(true);

  // Follow growth while pinned: the content's (new and growing messages, late layout) and the
  // viewport's (a card opening below the transcript shrinks it).
  useEffect(() => {
    const scroller = viewport.current;
    const body = content.current;

    if (!scroller || !body) {
      return;
    }

    const observer = new ResizeObserver(() => {
      if (pinnedRef.current) {
        scroller.scrollTo({ top: scroller.scrollHeight });
      }
    });

    observer.observe(body);
    observer.observe(scroller);

    return () => observer.disconnect();
  }, []);

  // A different conversation (opened from history, or reset) starts back at the bottom, and so
  // does the user's own send: they want to see it land and the reply arrive.
  const sending = useAssistantSelector(state => state.status === "sending");

  useEffect(() => {
    pinnedRef.current = true;
    setPinned(true);
    viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
  }, [sessionId, sending]);

  return (
    <div className="drawboy-conversation-shell">
      <ScrollArea
        className="drawboy-conversation"
        viewportRef={viewport}
        onScrollPositionChange={() => {
          const element = viewport.current;

          if (element) {
            const next = element.scrollHeight - element.scrollTop - element.clientHeight < PIN_THRESHOLD;

            pinnedRef.current = next;
            setPinned(next);
          }
        }}
      >
        <div ref={content} className="drawboy-conversation-body">
          {children ?? <MessageList />}
        </div>
      </ScrollArea>

      {/* The smooth glide re-enters the pin threshold, so the scroll handler restores the
          follow on arrival — and a wheel-up mid-glide keeps the follow dropped, as it should. */}
      {!pinned && hasMessages
        ? (
            <Tooltip label={locale.jumpToLatest}>
              <ActionIcon
                aria-label={locale.jumpToLatest}
                className="drawboy-jump-bottom"
                radius="xl"
                size={32}
                variant="default"
                onClick={() => {
                  viewport.current?.scrollTo({
                    top: viewport.current.scrollHeight,
                    behavior: "smooth"
                  });
                }}
              >
                <IconArrowDown size={16} />
              </ActionIcon>
            </Tooltip>
          )
        : null}
    </div>
  );
}

/**
 * A call that ran; the model's next round follows.
 */
const SETTLED: ReadonlySet<ToolState> = new Set(["output_available", "output_error", "output_denied"]);

// Whether the live turn is between visible output: nothing shown yet, a round opened without
// content, or a tool settled with the next round not begun.
function awaitingOutput(messages: UiMessage[]): boolean {
  const tail = messages.at(-1);

  if (tail?.role !== "assistant") {
    return true;
  }

  const last = tail.parts.at(-1);

  if (last === undefined || last.type === "step_start") {
    return true;
  }

  return last.type === "tool" && SETTLED.has(last.state);
}

/**
 * The live turn's activity at the transcript's tail: the wait for output, the provider hiccup
 * being retried, or a reply running without this view's stream.
 */
function TurnActivity() {
  const locale = useAssistantLocale();
  const status = useAssistantSelector(state => state.status);
  const retry = useAssistantSelector(state => state.retry);
  const waiting = useAssistantSelector(state => awaitingOutput(state.messages));

  if (status === "observing") {
    return (
      <Group gap={8} wrap="nowrap">
        <Loader size={14} />

        <Text c="dimmed" size="sm">
          {locale.observing}
        </Text>
      </Group>
    );
  }

  if (status === "idle") {
    return null;
  }

  if (retry) {
    return (
      <Group gap={8} wrap="nowrap">
        <Loader size={14} />

        <Text c="dimmed" size="sm">
          {locale.retrying(retry.attempt, retry.maxAttempts, locale.failureClasses[retry.code])}
        </Text>
      </Group>
    );
  }

  return waiting ? <Shimmer /> : null;
}

function copyAction(message: UiMessage): ReactNode {
  return <Actions message={message} />;
}

export interface MessageListProps {
  /**
   * What sits under each settled assistant message (by default its copy action).
   */
  actions?: (message: UiMessage) => ReactNode;
}

/**
 * The default transcript rendering: every message (keyed within its session, so nothing of one
 * conversation's view state leaks into another's), the actions under settled replies, and the
 * live turn's activity at the tail. A `log` region: assistive technology announces what is
 * added.
 */
export function MessageList({ actions = copyAction }: MessageListProps) {
  const locale = useAssistantLocale();
  const messages = useAssistantSelector(state => state.messages);
  const sessionId = useAssistantSelector(state => state.sessionId);
  const live = useAssistantSelector(state => state.status === "sending" || state.status === "streaming");
  const scope = sessionId ?? "new";

  return (
    <div aria-label={locale.assistantTitle} className="drawboy-message-list" role="log">
      {messages.map((message, index) => {
        const streaming = live && index === messages.length - 1;

        return (
          <Fragment key={`${scope}:${index}`}>
            <Message live={streaming} message={message} />
            {message.role === "assistant" && !streaming ? actions(message) : null}
          </Fragment>
        );
      })}

      <TurnActivity />
    </div>
  );
}
