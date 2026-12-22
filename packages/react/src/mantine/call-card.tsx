// The card a call waits behind, in the place of its call. Answering resumes the same turn where it
// stands, and the card's message stays mounted wherever the transcript scrolls, so what the user
// did in it is never lost. It stays while its answer travels (inert), so an answer that fails leaves
// every entry as it was. The card takes the focus when it appears — unless the user is busy
// elsewhere on the page, or in the composer, where words answer an approval as well — and hands it
// back to the composer when it goes.

import type { Interaction } from "@coldsmirk/drawboy-core";

import type { ToolCardProps } from "../faces";

import { useEffect, useLayoutEffect, useRef } from "react";

import { RenderBoundary } from "../boundary";
import { useFocusHandedBack } from "../composer-focus";
import { useAssistantUi } from "../context";
import { faceMember } from "../faces";
import { useWaitingCardFrame } from "../waiting-card-view";
import { ApprovalCard } from "./approval-card";
import { QuestionCard } from "./question-card";

// Whether a card that appears may take the focus: from nothing, or from the panel it stands in —
// but never from the composer while it asks for an approval, which words typed there answer too.
function mayTakeFocus(frame: HTMLElement, kind: Interaction["kind"]): boolean {
  const active = document.activeElement;

  if (active === null || active === document.body) {
    return true;
  }

  return (frame.closest(".drawboy-panel")?.contains(active) ?? false)
    && (kind !== "approval" || active.closest(".drawboy-composer") === null);
}

function DefaultCard({ call, waiting }: ToolCardProps) {
  const { interaction } = waiting;

  return interaction.kind === "question"
    ? <QuestionCard call={call} questions={interaction.questions} waiting={waiting} />
    : <ApprovalCard call={call} waiting={waiting} />;
}

/**
 * The waiting card of a call: the host's where its face has one, else the kit's, which also stands
 * in for one that throws.
 */
export function CallCard({ call, waiting }: ToolCardProps) {
  const { locale, ...faces } = useAssistantUi();
  const handedBack = useFocusHandedBack();
  const reportFrame = useWaitingCardFrame();
  const frame = useRef<HTMLDivElement>(null);
  const Card = faceMember(call.name, "card", faces);
  const { id, kind } = waiting.interaction;
  const fallback = <DefaultCard call={call} waiting={waiting} />;

  useEffect(() => {
    // Where the reader stands is theirs: a card below never pulls them down to it.
    if (frame.current && mayTakeFocus(frame.current, kind)) {
      frame.current.focus({ preventScroll: true });
    }
  }, [id, kind]);

  // The transcript follows where the card stands.
  useLayoutEffect(() => {
    reportFrame(frame.current);

    return () => reportFrame(null);
  }, [id, reportFrame]);

  return (
    <div
      key={id}
      ref={frame}
      aria-label={locale.interactionWaiting[kind]}
      className="drawboy-card-frame"
      role="region"
      tabIndex={-1}
      {...handedBack}
    >
      {Card
        ? (
            <RenderBoundary fallback={fallback} resetKey={waiting.interaction}>
              <Card call={call} waiting={waiting} />
            </RenderBoundary>
          )
        : fallback}
    </div>
  );
}
