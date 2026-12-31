// The formed surfaces, composed FROM the exported compounds (never a private fork of them):
// <AssistantPanel> fills whatever box the host gives it; <AssistantDrawer> docks it at the
// window's edge as a non-modal side panel — the user keeps working in the page beside it, so it
// is a labelled complementary region, not a dialog.

import type { UiMessage } from "@coldsmirk/drawboy-core";
import type { MantineTransition } from "@mantine/core";
import type { ReactNode } from "react";

import type { ComposerProps } from "./composer";

import { ActionIcon, Group, Loader, Portal, Stack, Text, Tooltip, Transition } from "@mantine/core";
import clsx from "clsx";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { IconPlus, IconSparkles } from "../icons";
import { Composer } from "./composer";
import { ContextGauge } from "./context-gauge";
import { Conversation } from "./conversation";
import { ErrorBanner } from "./error-banner";
import { keepEscape } from "./escape";
import { ModelPicker } from "./model-picker";
import { SessionMenu } from "./session-menu";
import { Suggestions } from "./suggestions";

export type AssistantPanelPart = "empty" | "foot" | "header" | "root" | "title";

export interface AssistantPanelProps extends Pick<ComposerProps, "confirmImages" | "placeholder" | "textareaProps"> {
  /**
   * Starter prompts for the empty state.
   */
  suggestions?: string[];
  /**
   * Under the empty state's title: what this assistant is for, or how to set it up while it is off.
   */
  emptyState?: ReactNode;
  /**
   * Extra header actions, before the history and new-conversation buttons.
   */
  headerActions?: ReactNode;
  /**
   * What stands in the composer's toolbar, in place of the {@link ModelPicker} and the {@link
   * ContextGauge}: give them back beside a control of the host's, or `null` for none.
   */
  toolbar?: ReactNode;
  /**
   * What sits under each settled assistant message (by default its copy action).
   */
  messageActions?: (message: UiMessage) => ReactNode;
  /**
   * Whether the client's latest error stands above the composer (it does, unless this says not: for
   * a host that tells of errors itself, through the client's `onError`).
   */
  showErrors?: boolean;
  classNames?: Partial<Record<AssistantPanelPart, string>>;
}

const NO_SUGGESTIONS: string[] = [];

const TOOLBAR = (
  <>
    <ModelPicker />
    <ContextGauge />
  </>
);

function Empty({
  className,
  suggestions,
  children
}: { className: string | undefined; suggestions: string[]; children: ReactNode }) {
  const locale = useAssistantLocale();
  // A stored conversation loading into an empty view: its welcome would flash before it.
  const loading = useAssistantSelector(state => state.loadingSession);

  return (
    <div className={clsx("drawboy-empty", className)}>
      {loading
        ? <Loader aria-label={locale.loadingSession} size="sm" />
        : (
            <Stack align="center" gap="xs">
              <IconSparkles className="drawboy-brand" size={28} />
              <Text fw={600}>{locale.emptyTitle}</Text>
              {children}
              <Suggestions prompts={suggestions} />
            </Stack>
          )}
    </div>
  );
}

export function AssistantPanel({
  suggestions = NO_SUGGESTIONS,
  placeholder,
  textareaProps,
  confirmImages,
  emptyState,
  headerActions,
  toolbar = TOOLBAR,
  messageActions,
  showErrors = true,
  classNames
}: AssistantPanelProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const hasMessages = useAssistantSelector(state => state.messages.length > 0);

  return (
    <div className={clsx("drawboy-panel", classNames?.root)} onFocus={keepEscape}>
      <Group className={clsx("drawboy-panel-header", classNames?.header)} gap="xs" justify="space-between" wrap="nowrap">
        <Group className={clsx("drawboy-panel-title", classNames?.title)} gap="xs" wrap="nowrap">
          <IconSparkles className="drawboy-brand" size={18} />

          <Text className="drawboy-nowrap" fw={600}>
            {locale.assistantTitle}
          </Text>
        </Group>

        <Group gap={8} wrap="nowrap">
          {headerActions}
          <SessionMenu />

          <Tooltip label={locale.newSession}>
            <ActionIcon aria-label={locale.newSession} variant="subtle" onClick={() => client.newSession()}>
              <IconPlus size={18} />
            </ActionIcon>
          </Tooltip>
        </Group>
      </Group>

      {hasMessages
        ? <Conversation actions={messageActions} />
        : <Empty className={classNames?.empty} suggestions={suggestions}>{emptyState}</Empty>}

      <Stack className={clsx("drawboy-panel-foot", classNames?.foot)} gap="xs">
        {showErrors ? <ErrorBanner /> : null}
        <Composer confirmImages={confirmImages} placeholder={placeholder} textareaProps={textareaProps} toolbar={toolbar} />
      </Stack>
    </div>
  );
}

export interface AssistantDrawerProps extends AssistantPanelProps {
  opened: boolean;
  /**
   * Drawer width (px; capped at the window's).
   */
  width?: number;
}

const SLIDE_IN: MantineTransition = {
  in: { transform: "translateX(0)" },
  out: { transform: "translateX(100%)" },
  transitionProperty: "transform"
};

export function AssistantDrawer({
  opened,
  width = 560,
  ...panel
}: AssistantDrawerProps) {
  const locale = useAssistantLocale();

  // Kept mounted while closed: the conversation, a running reply, and every draft survive.
  return (
    <Portal>
      <Transition keepMounted duration={200} mounted={opened} transition={SLIDE_IN}>
        {styles => (
          <aside
            aria-label={locale.assistantTitle}
            className="drawboy-drawer"
            // The slide is runtime state and the width a prop: inline is the only place for them.
            style={{ ...styles, width }}
          >
            <AssistantPanel {...panel} />
          </aside>
        )}
      </Transition>
    </Portal>
  );
}
