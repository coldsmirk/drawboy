// The formed surfaces, composed FROM the exported compounds (never a private fork of them):
// <AssistantPanel> fills whatever box the host gives it; <AssistantDrawer> docks it at the
// window's edge as a non-modal side panel — the user keeps working in the page beside it, so it
// is a labelled complementary region, not a dialog.

import type { AdminClient, UiMessage } from "@coldsmirk/drawboy-core";
import type { MantineTransition } from "@mantine/core";
import type { ReactNode } from "react";

import { ActionIcon, Group, Loader, Portal, Stack, Text, Tooltip, Transition } from "@mantine/core";
import { useState } from "react";

import { Composer } from "./composer";
import { useAssistant, useAssistantLocale, useAssistantSelector } from "./context";
import { ContextGauge } from "./context-gauge";
import { Conversation } from "./conversation";
import { keepEscape } from "./escape";
import { IconPlus, IconSparkles } from "./icons";
import { InteractionCard } from "./interaction-cards";
import { ModelPicker } from "./model-picker";
import { ModelSwitcher } from "./model-switcher";
import { NoticeBanner } from "./notice-banner";
import { SessionMenu } from "./session-menu";
import { Suggestions } from "./suggestions";

export interface AssistantPanelProps {
  /**
   * Starter prompts for the empty state.
   */
  suggestions?: string[];
  /**
   * The host's per-turn context payload, captured at send time.
   */
  getContext?: () => unknown;
  /**
   * Rendered under the empty-state title (e.g. setup guidance when the status says disabled).
   */
  emptyState?: ReactNode;
  /**
   * An operator's admin client: the model picker then also opens the default-model switcher.
   * Without one it offers the user's choice among the models on offer (or only names the model,
   * when there is one).
   */
  admin?: AdminClient;
  /**
   * A slot linking to the host's settings surface, shown in the model switcher.
   */
  settingsLink?: ReactNode;
  /**
   * Extra header actions, before the history and new-conversation buttons.
   */
  headerActions?: ReactNode;
  /**
   * Extra composer toolbar content, after the model chip and the context gauge.
   */
  toolbar?: ReactNode;
  /**
   * What sits under each settled assistant message (by default its copy action).
   */
  messageActions?: (message: UiMessage) => ReactNode;
  /**
   * Render the client's notices as a banner (the default). Turn it off when the host surfaces
   * them itself through the client's `notify`.
   */
  notices?: boolean;
}

const NO_SUGGESTIONS: string[] = [];

export function AssistantPanel({
  suggestions = NO_SUGGESTIONS,
  getContext,
  emptyState,
  admin,
  settingsLink,
  headerActions,
  toolbar,
  messageActions,
  notices = true
}: AssistantPanelProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const hasMessages = useAssistantSelector(state => state.messages.length > 0);
  const parked = useAssistantSelector(state => state.pendingInteraction !== null);
  // A stored conversation loading into an empty view: its welcome would flash before it.
  const loadingInto = useAssistantSelector(state => state.loadingSession && state.messages.length === 0);
  const [switcherOpen, setSwitcherOpen] = useState(false);

  return (
    <div className="drawboy-panel" onFocus={keepEscape}>
      <Group className="drawboy-panel-header" gap="xs" justify="space-between" wrap="nowrap">
        <Group className="drawboy-panel-title" gap="xs" wrap="nowrap">
          <IconSparkles className="drawboy-brand drawboy-shrink0" size={18} />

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
        : loadingInto
          ? (
              <div className="drawboy-empty">
                <Loader aria-label={locale.loadingSession} size="sm" />
              </div>
            )
          : (
              <div className="drawboy-empty">
                <Stack align="center" gap="xs">
                  <IconSparkles className="drawboy-brand" size={28} />
                  <Text fw={600}>{locale.emptyTitle}</Text>

                  <Text c="dimmed" size="sm">
                    {locale.emptyDescription}
                  </Text>

                  {emptyState}
                  <Suggestions getContext={getContext} prompts={suggestions} />
                </Stack>
              </div>
            )}

      <Stack className="drawboy-panel-foot" data-parked={parked || undefined} gap="xs">
        {notices ? <NoticeBanner /> : null}
        <InteractionCard />

        <Composer
          getContext={getContext}
          toolbar={(
            <>
              <ModelPicker onSwitchDefault={admin ? () => setSwitcherOpen(true) : undefined} />
              <ContextGauge />
              {toolbar}
            </>
          )}
        />
      </Stack>

      {admin
        ? (
            <ModelSwitcher
              admin={admin}
              opened={switcherOpen}
              settingsLink={settingsLink}
              onClose={() => setSwitcherOpen(false)}
              onSwitched={() => {
                void client.refreshStatus();
              }}
            />
          )
        : null}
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
