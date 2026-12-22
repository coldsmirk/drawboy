// The transcript: the conversation's messages in a Mantine ScrollArea, virtualized with TanStack
// Virtual — only the messages near the viewport are mounted, so a long conversation costs what
// its visible part costs. It follows the transcript's growth while the reader is pinned to the
// bottom — streamed tokens and asynchronous growth alike (a diagram rendering, an image
// loading) — so scrolling up to re-read never fights the incoming tokens, and a floating button
// jumps back once the follow is dropped (scrolling near the bottom, by button or by hand,
// restores it).
//
// A message scrolled out of reach unmounts; the reader's choices inside it survive in the view
// state (view-state.tsx), and the messages holding the reader's focus, their text selection, or a
// card that waits on them are never let go. A card out of view is said by the floating button,
// which leads to it. Assistive technology hears the tail: only the latest message is a live region,
// so history mounting on a scroll is never announced as news — and a card, which appears inside a
// message still being written, is announced beside it.

import type { AssistantClientState, UiMessage } from "@coldsmirk/drawboy-core";
import type { Range, Rect, VirtualItem, Virtualizer } from "@tanstack/react-virtual";
import type { ReactNode } from "react";

import type { BlockFaces } from "./transcript-blocks";

import { ActionIcon, Button, Group, Loader, ScrollArea, Text, Tooltip, VisuallyHidden } from "@mantine/core";
import { defaultRangeExtractor, measureElement, observeElementRect, useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import { Actions } from "./actions";
import { useAssistantLocale, useAssistantSelector, useAssistantUi } from "./context";
import { IconArrowDown } from "./icons";
import { Message } from "./message";
import { blocksOf, underWay } from "./transcript-blocks";
import { ViewStateRoot, ViewStateScope } from "./view-state";
import { Working } from "./working";

/**
 * How close to the bottom still counts as pinned (px).
 */
const PIN_THRESHOLD = 48;

/**
 * Messages kept mounted beyond each edge of the viewport.
 */
const OVERSCAN = 3;

/**
 * What a message not yet measured is taken to be (px), by role.
 */
const ESTIMATED_SIZE: Record<UiMessage["role"], number> = {
  user: 72,
  assistant: 280,
  compaction: 48
};

/**
 * What stays of the transcript above a card brought to its top (px).
 */
const CARD_HEADROOM = 12;

/**
 * The frames a card is held at its top for, while the messages above it take their measured sizes.
 */
const AIMING_FRAMES = 8;

/**
 * Beyond this many viewports the jump back lands at once: a glide would mount every message it
 * passes.
 */
const GLIDE_LIMIT = 3;

type TranscriptVirtualizer = Virtualizer<HTMLDivElement, HTMLDivElement>;

// A hidden panel (the drawer stays mounted while closed) lays out at zero. That is no size: the
// virtualizer keeps the last real one, so nothing unmounts or remeasures while hidden.
function observeShownRect(instance: TranscriptVirtualizer, onRect: (rect: Rect) => void) {
  return observeElementRect(instance, rect => {
    if (rect.height > 0) {
      onRect(rect);
    }
  });
}

function measureShown(element: HTMLDivElement, entry: ResizeObserverEntry | undefined, instance: TranscriptVirtualizer): number {
  const size = measureElement(element, entry, instance);

  if (size > 0) {
    return size;
  }

  const index = instance.indexFromElement(element);

  return instance.itemSizeCache.get(instance.options.getItemKey(index)) ?? instance.options.estimateSize(index);
}

// Whether a message's change of size moves the scroll position with it, so what the reader sees
// stays put: a message first measured with its top above the viewport, or one remeasured wholly
// above it. TanStack's default skips the second while the reader scrolls up — exactly when a
// diagram above them renders — so this keeps it in both directions, as native scroll anchoring
// does.
function keepsReadingPosition(item: VirtualItem, _delta: number, instance: TranscriptVirtualizer): boolean {
  const fold = (instance.scrollOffset ?? 0) + instance.scrollAdjustments;

  return instance.itemSizeCache.has(item.key) ? item.end <= fold : item.start < fold;
}

// The places a shrink of the transcript vacates, renewed: the message that next takes each is
// another one (a rolled-back send is the only shrink).
function renew(renewed: ReadonlyMap<number, number>, from: number, to: number): ReadonlyMap<number, number> {
  const next = new Map(renewed);

  for (let index = from; index < to; index++) {
    next.set(index, (next.get(index) ?? 0) + 1);
  }

  return next;
}

// The index of the transcript slot `node` sits in, when it sits in one inside `scroller`.
function slotOf(scroller: HTMLElement, node: Node | null): number | null {
  const element = node instanceof Element ? node : node?.parentElement;
  const slot = element?.closest<HTMLElement>(".drawboy-message-slot");

  return slot && scroller.contains(slot) ? Number(slot.dataset.index) : null;
}

// Whether the live turn is between visible output: nothing shown yet, a round opened without
// content, or a call settled with the next round not begun. An activity line at the tail says so
// itself.
function awaitingOutput(messages: UiMessage[], faces: BlockFaces): boolean {
  const tail = messages.at(-1);

  if (tail?.role !== "assistant") {
    return true;
  }

  const block = blocksOf(tail.parts, faces).at(-1);

  if (block === undefined) {
    return true;
  }

  if (block.kind === "activity" || tail.parts.some(part => part.type === "tool" && underWay(part.state))) {
    return false;
  }

  return block.part.type === "tool" || block.part.type === "data" || tail.parts.at(-1)?.type === "step_start";
}

// The card that waits, wherever it stands in the transcript.
function waitingCard(scroller: HTMLElement): HTMLElement | null {
  return scroller.querySelector<HTMLElement>(".drawboy-card-frame");
}

// Whether any of `card` is on view in `scroller`.
function onView(scroller: HTMLElement, card: HTMLElement | null): boolean {
  if (card === null) {
    return false;
  }

  const [view, box] = [scroller.getBoundingClientRect(), card.getBoundingClientRect()];

  return box.bottom > view.top && box.top < view.bottom;
}

// The message whose card waits.
function waitingAt({ messages, pendingInteraction }: AssistantClientState): number | null {
  if (pendingInteraction === null) {
    return null;
  }

  const at = messages.findLastIndex(message => message.role === "assistant"
    && message.parts.some(part => part.type === "tool" && part.tool_call_id === pendingInteraction.toolCallId));

  return at === -1 ? null : at;
}

/**
 * The live turn's activity at the transcript's tail: the wait for output, the provider hiccup
 * being retried, or a reply running without this view's stream.
 */
function TurnActivity() {
  const locale = useAssistantLocale();
  const status = useAssistantSelector(state => state.status);
  const retry = useAssistantSelector(state => state.retry);
  const faces = useAssistantUi();
  const waiting = useAssistantSelector(state => awaitingOutput(state.messages, faces));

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

  return waiting ? <Working>{locale.thinking}</Working> : null;
}

function copyAction(message: UiMessage): ReactNode {
  return <Actions message={message} />;
}

/**
 * The way back to the transcript's end, over its lower edge: a button, saying what waits there on
 * the user where something does.
 */
function JumpToLatest({ waiting, onJump }: { waiting: string | null; onJump: () => void }) {
  const locale = useAssistantLocale();

  return waiting === null
    ? (
        <Tooltip label={locale.jumpToLatest}>
          <ActionIcon
            aria-label={locale.jumpToLatest}
            className="drawboy-jump drawboy-raised"
            radius="xl"
            size={32}
            variant="default"
            onClick={onJump}
          >
            <IconArrowDown size={16} />
          </ActionIcon>
        </Tooltip>
      )
    : (
        <Button
          className="drawboy-jump drawboy-raised"
          leftSection={<IconArrowDown size={14} />}
          radius="xl"
          size="xs"
          variant="default"
          onClick={onJump}
        >
          {waiting}
        </Button>
      );
}

export interface ConversationProps {
  /**
   * What sits under each settled assistant message (by default its copy action).
   */
  actions?: (message: UiMessage) => ReactNode;
}

/**
 * The transcript: every message (virtualized), the actions under settled replies, and the live
 * turn's activity at the tail.
 */
export function Conversation({ actions = copyAction }: ConversationProps) {
  const sessionId = useAssistantSelector(state => state.sessionId);

  // Another conversation is another transcript: fresh measurements, fresh view state, and the
  // reader back at the bottom.
  return <Transcript key={sessionId ?? "new"} actions={actions} />;
}

function Transcript({ actions }: Required<ConversationProps>) {
  const locale = useAssistantLocale();
  const messages = useAssistantSelector(state => state.messages);
  const live = useAssistantSelector(state => state.status === "sending" || state.status === "streaming");
  const sending = useAssistantSelector(state => state.status === "sending");
  const viewport = useRef<HTMLDivElement>(null);
  // The follow decision reads the ref (the observer's callback outlives renders); the state
  // drives the jump button.
  const pinnedRef = useRef(true);
  const [pinned, setPinned] = useState(true);
  const scrolling = useRef(false);
  // The messages the reader holds stay mounted however far the transcript scrolls from them, since
  // unmounting one would take the reader's place with it: the one the focus last entered (a
  // control in it, or an overlay opened from it — a modal traps the focus, and React bubbles its
  // events through the portal), held until the focus enters another; and the ones a text
  // selection starts and ends in. So does the one whose card waits: what the user did in the card is
  // in it.
  const [focused, setFocused] = useState<number | null>(null);
  const [selected, setSelected] = useState<readonly number[]>([]);
  const waiting = useAssistantSelector(waitingAt);
  const waitingKind = useAssistantSelector(state => state.pendingInteraction?.kind ?? null);
  const waitingId = useAssistantSelector(state => state.pendingInteraction?.id ?? null);
  // Whether any of the card that waits is on view, as of the latest scroll.
  const [cardShown, setCardShown] = useState(true);
  // Hidden (the drawer stays mounted while closed), the transcript has no geometry to follow by:
  // what arrives meanwhile is followed, or not, once it is shown again.
  const [hidden, setHidden] = useState(false);
  // Each message keeps its view state and measured size under its place — renewed when a
  // rolled-back send vacates it, so the next message there inherits neither.
  const [places, setPlaces] = useState(() => {
    return { count: messages.length, renewed: new Map() as ReadonlyMap<number, number> };
  });

  if (messages.length !== places.count) {
    setPlaces({
      count: messages.length,
      renewed: messages.length < places.count ? renew(places.renewed, messages.length, places.count) : places.renewed
    });
  }

  function follow(next: boolean) {
    pinnedRef.current = next;
    setPinned(next);
  }

  const keyOf = useCallback((index: number) => {
    const renewal = places.renewed.get(index);

    return renewal === undefined ? String(index) : `${index}.${renewal}`;
  }, [places.renewed]);

  const keepHeld = useCallback((range: Range) => {
    const indexes = defaultRangeExtractor(range);
    // (A send rolled back shortens the transcript.)
    const held = [focused, waiting, ...selected].filter((index): index is number => index !== null && index < range.count && !indexes.includes(index));

    return held.length === 0 ? indexes : [...new Set([...indexes, ...held])].toSorted((a, b) => a - b);
  }, [focused, waiting, selected]);

  const virtualizer = useVirtualizer({
    count: messages.length,
    getScrollElement: () => viewport.current,
    estimateSize: index => ESTIMATED_SIZE[messages[index]!.role],
    getItemKey: keyOf,
    overscan: OVERSCAN,
    rangeExtractor: keepHeld,
    // Anchored at the end: while the reader is within the pin threshold, growth at the bottom (a
    // reply streaming, a message arriving) is followed as it lands; a message remeasured above
    // the viewport never shifts what is being read.
    anchorTo: "end",
    followOnAppend: !hidden,
    scrollEndThreshold: PIN_THRESHOLD,
    // Positions and the height go straight to the DOM: a scroll, or a message growing, re-renders
    // nothing — only a change of the mounted range does.
    directDomUpdates: true,
    // A measurement is applied in the next frame, not inside the ResizeObserver callback: the
    // ScrollArea observes its content too, and a height written in the callback would leave that
    // observation undelivered ("ResizeObserver loop completed…", an error event per resize).
    useAnimationFrameWithResizeObserver: true,
    observeElementRect: observeShownRect,
    measureElement: measureShown,
    onChange: instance => {
      const settled = scrolling.current && !instance.isScrolling;

      scrolling.current = instance.isScrolling;

      // Hidden, the transcript has no end to be at: the follow stands as it was.
      if (instance.scrollElement?.clientHeight === 0) {
        return;
      }

      const atEnd = instance.isAtEnd();

      // Only a scroll that settles away from the end unpins — on the way, the virtualizer's own
      // corrections pass through places the reader never chose.
      if (atEnd || settled) {
        follow(atEnd);
      }
    }
  });

  // A transcript opens at its latest message (and stays there while the tail measures).
  useLayoutEffect(() => {
    virtualizer.shouldAdjustScrollPositionOnItemSizeChange = keepsReadingPosition;
    virtualizer.scrollToEnd();
  }, [virtualizer]);

  // The user's own send brings the reader back down: they want to see it land and the reply
  // arrive.
  useEffect(() => {
    if (!sending) {
      return;
    }

    follow(true);
    virtualizer.scrollToEnd();
  }, [sending, virtualizer]);

  // A reader at the bottom stays there while the viewport resizes (a card opening below it, the
  // composer growing). Where they stood is read against the height before the resize — the
  // follow drops only once a scroll settles, so it would pull back a reader scrolling away. A
  // viewport shown again (hidden is no size at all) goes by the follow instead: the transcript
  // may have grown meanwhile. The content is what it was, so this is one correction; growth
  // meanwhile is the anchoring's to follow.
  useEffect(() => {
    const scroller = viewport.current;

    if (!scroller) {
      return;
    }

    let height = scroller.clientHeight;
    const observer = new ResizeObserver(() => {
      const before = height;

      height = scroller.clientHeight;
      setHidden(height === 0);

      if (height === 0) {
        return;
      }

      const atEnd = before === 0
        ? pinnedRef.current
        : scroller.scrollHeight - scroller.scrollTop - before <= PIN_THRESHOLD;

      if (atEnd) {
        virtualizer.scrollToOffset(virtualizer.getTotalSize());
      }
    });

    observer.observe(scroller);

    return () => observer.disconnect();
  }, [virtualizer]);

  // A card that appears is read from its top: one taller than the viewport, which following the
  // transcript would show the end of, is brought to it — again each frame while the messages around
  // it are still being measured. Through the virtualizer, which would else take a scroll it did not
  // make for the end moving, and follow it.
  useEffect(() => {
    if (waitingId === null) {
      return;
    }

    setCardShown(true);

    let frames = 0;
    let frame = requestAnimationFrame(aim);

    function aim(): void {
      const scroller = viewport.current;
      const card = scroller === null ? null : waitingCard(scroller);
      const following = frames > 0 || pinnedRef.current;

      if (!scroller || !card || !following || card.offsetHeight <= scroller.clientHeight || frames === AIMING_FRAMES) {
        return;
      }

      const off = card.getBoundingClientRect().top - scroller.getBoundingClientRect().top - CARD_HEADROOM;

      if (Math.abs(off) > 1) {
        virtualizer.scrollToOffset(scroller.scrollTop + off);
      }

      frames += 1;
      frame = requestAnimationFrame(aim);
    }

    return () => cancelAnimationFrame(frame);
  }, [waitingId, virtualizer]);

  // The reader's text selection, by the messages its two ends sit in.
  useEffect(() => {
    const scroller = viewport.current;

    if (!scroller) {
      return;
    }

    const onSelectionChange = () => {
      const selection = document.getSelection();
      const ends = selection === null || selection.isCollapsed ? [] : [selection.anchorNode, selection.focusNode];
      const next = [...new Set(ends.map(node => slotOf(scroller, node)))]
        .filter(index => index !== null)
        .toSorted((a, b) => a - b);

      setSelected(current => current.length === next.length && current.every((index, at) => index === next[at]) ? current : next);
    };

    document.addEventListener("selectionchange", onSelectionChange);

    return () => document.removeEventListener("selectionchange", onSelectionChange);
  }, []);

  function toLatest() {
    const far = virtualizer.getDistanceFromEnd() > GLIDE_LIMIT * (virtualizer.scrollRect?.height ?? 0);

    // A glide pins on arrival — and a wheel-up mid-glide keeps the follow dropped, as it should.
    virtualizer.scrollToEnd({ behavior: far ? "auto" : "smooth" });
  }

  return (
    <ViewStateRoot>
      <div className="drawboy-conversation-shell">
        <ScrollArea
          className="drawboy-conversation"
          viewportRef={viewport}
          // Reaching the end pins at once (the virtualizer reports a scroll only as it settles).
          onScrollPositionChange={({ y }) => {
            const element = viewport.current;

            if (!element) {
              return;
            }

            setCardShown(onView(element, waitingCard(element)));

            if (element.scrollHeight - y - element.clientHeight <= PIN_THRESHOLD) {
              follow(true);
            }
          }}
        >
          <div
            ref={virtualizer.containerRef}
            aria-label={locale.assistantTitle}
            className="drawboy-transcript"
            role="list"
          >
            {virtualizer.getVirtualItems().map(item => {
              const message = messages[item.index]!;
              const tail = item.index === messages.length - 1;
              const streaming = live && tail;

              // Only the tail is live: a message arriving and the reply settling are announced,
              // history remounting on a scroll is not. A streaming message is busy, so the reply
              // is announced once it settles rather than token by token.
              return (
                <div
                  key={item.key}
                  ref={virtualizer.measureElement}
                  aria-live={tail ? "polite" : undefined}
                  aria-posinset={item.index + 1}
                  aria-setsize={messages.length}
                  className="drawboy-message-slot"
                  data-index={item.index}
                  data-tail={tail || undefined}
                  role="listitem"
                  onFocus={() => setFocused(item.index)}
                >
                  <ViewStateScope id={String(item.key)}>
                    <Message live={streaming} message={message} />
                    {message.role === "assistant" && !streaming ? actions(message) : null}
                  </ViewStateScope>

                  {tail ? <TurnActivity /> : null}
                </div>
              );
            })}
          </div>
        </ScrollArea>

        {!pinned && messages.length > 0
          ? (
              <JumpToLatest
                waiting={waitingKind === null || cardShown ? null : locale.interactionWaiting[waitingKind]}
                onJump={() => {
                  toLatest();

                  // To a card that waits, with the focus: the way there is the way to answer it.
                  if (viewport.current) {
                    waitingCard(viewport.current)?.focus({ preventScroll: true });
                  }
                }}
              />
            )
          : null}

        <VisuallyHidden role="status">
          {waitingKind === null ? null : locale.interactionWaiting[waitingKind]}
        </VisuallyHidden>
      </div>
    </ViewStateRoot>
  );
}
