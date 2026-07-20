// The transcript viewport: a Mantine ScrollArea whose auto-follow only runs while the reader is
// pinned to the bottom — scrolling up to re-read never fights the incoming tokens.

import type { ReactNode } from "react";

import { ScrollArea } from "@mantine/core";
import { useEffect, useRef } from "react";

import { useAssistantState } from "./context";
import { Message } from "./message";

/**
 * How close to the bottom still counts as pinned (px).
 */
const PIN_THRESHOLD = 48;

export function Conversation({ children }: { children?: ReactNode }) {
  const {
    messages,
    sessionId,
    pendingInteraction
  } = useAssistantState();
  const viewport = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);

  useEffect(() => {
    if (pinned.current) {
      viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
    }
  }, [messages, pendingInteraction]);

  // A different conversation (opened from history, or reset) starts back at the bottom.
  useEffect(() => {
    pinned.current = true;
    viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
  }, [sessionId]);

  return (
    <ScrollArea
      className="drawboy-conversation"
      viewportRef={viewport}
      onScrollPositionChange={() => {
        const element = viewport.current;

        if (element) {
          pinned.current
            = element.scrollHeight - element.scrollTop - element.clientHeight < PIN_THRESHOLD;
        }
      }}
    >
      <div className="drawboy-conversation-body">
        {children ?? <MessageList />}
      </div>
    </ScrollArea>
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
