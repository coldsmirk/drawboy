// The transcript viewport: a Mantine ScrollArea whose auto-follow only runs while the reader is
// pinned to the bottom — scrolling up to re-read never fights the incoming tokens — plus a
// floating jump-back button that appears once the follow is dropped (scrolling near the bottom,
// by button or by hand, restores it).

import type { ReactNode } from "react";

import { ActionIcon, ScrollArea, Tooltip } from "@mantine/core";
import { useEffect, useRef, useState } from "react";

import { useAssistantLocale, useAssistantState } from "./context";
import { IconArrowDown } from "./icons";
import { Message } from "./message";

/**
 * How close to the bottom still counts as pinned (px).
 */
const PIN_THRESHOLD = 48;

export function Conversation({ children }: { children?: ReactNode }) {
  const locale = useAssistantLocale();
  const {
    messages,
    sessionId,
    pendingInteraction
  } = useAssistantState();
  const viewport = useRef<HTMLDivElement>(null);
  const [pinned, setPinned] = useState(true);

  useEffect(() => {
    if (pinned) {
      viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
    }
  }, [pinned, messages, pendingInteraction]);

  // A different conversation (opened from history, or reset) starts back at the bottom.
  useEffect(() => {
    setPinned(true);
    viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
  }, [sessionId]);

  return (
    <div className="drawboy-conversation-shell">
      <ScrollArea
        className="drawboy-conversation"
        viewportRef={viewport}
        onScrollPositionChange={() => {
          const element = viewport.current;

          if (element) {
            setPinned(element.scrollHeight - element.scrollTop - element.clientHeight < PIN_THRESHOLD);
          }
        }}
      >
        <div className="drawboy-conversation-body">
          {children ?? <MessageList />}
        </div>
      </ScrollArea>

      {/* The smooth glide re-enters the pin threshold, so the scroll handler restores the
          follow on arrival — and a wheel-up mid-glide keeps the follow dropped, as it should. */}
      {!pinned && messages.length > 0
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
 * The default transcript rendering: every message, live cues on the tail.
 */
export function MessageList() {
  const { messages, status } = useAssistantState();
  const streaming = status === "streaming";

  return (
    <div className="drawboy-message-list">
      {messages.map((message, index) => {
        const isTail = index === messages.length - 1;

        return <Message key={index} message={message} streaming={streaming && isTail} />;
      })}
    </div>
  );
}
