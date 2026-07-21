// The formed surfaces, composed FROM the exported compounds (never a private fork of them):
// <AssistantPanel> fills whatever box the host gives it; <AssistantDrawer> hangs it in an
// overlay-free Mantine drawer so the user keeps working underneath.

import type { AssistantStatus } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { ActionIcon, Drawer, Group, Stack, Text, Tooltip } from "@mantine/core";
import { useEffect, useState } from "react";

import { Composer } from "./composer";
import { useAssistant, useAssistantLocale, useAssistantState } from "./context";
import { ContextGauge } from "./context-gauge";
import { Conversation } from "./conversation";
import { IconPlus, IconSparkles } from "./icons";
import { InteractionCard } from "./interaction-cards";
import { ModelChip, ModelSwitcher } from "./model-switcher";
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
   * Rendered under the empty-state title (e.g. setup guidance when the probe says disabled).
   */
  emptyState?: ReactNode;
  /**
   * A slot linking to the host's settings surface, shown in the model switcher.
   */
  settingsLink?: ReactNode;
}

const NO_SUGGESTIONS: string[] = [];

export function AssistantPanel({
  suggestions = NO_SUGGESTIONS,
  getContext,
  emptyState,
  settingsLink
}: AssistantPanelProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const { messages } = useAssistantState();
  const [status, setStatus] = useState<AssistantStatus | null>(null);
  const [switcherOpen, setSwitcherOpen] = useState(false);

  function probeStatus() {
    client
      .fetchStatus()
      .then(setStatus)
      .catch(() => setStatus(null));
  }

  useEffect(probeStatus, [client]);

  return (
    <div className="drawboy-panel">
      <Group className="drawboy-panel-header" gap="xs" justify="space-between" wrap="nowrap">
        <Group className="drawboy-panel-title" gap="xs" wrap="nowrap">
          <IconSparkles className="drawboy-brand drawboy-shrink0" size={18} />

          <Text className="drawboy-nowrap" fw={600}>
            {locale.assistantTitle}
          </Text>
        </Group>

        <Group gap={8} wrap="nowrap">
          <SessionMenu />

          <Tooltip label={locale.newSession}>
            <ActionIcon aria-label={locale.newSession} variant="subtle" onClick={() => client.newSession()}>
              <IconPlus size={18} />
            </ActionIcon>
          </Tooltip>
        </Group>
      </Group>

      {messages.length === 0
        ? (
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
          )
        : <Conversation />}

      <Stack className="drawboy-panel-foot" gap="xs">
        <InteractionCard />

        <Composer
          getContext={getContext}
          supportsVision={status?.vision ?? false}
          toolbar={(
            <>
              {status?.model
                ? <ModelChip model={status.model} onClick={() => setSwitcherOpen(true)} />
                : null}

              <ContextGauge />
            </>
          )}
        />
      </Stack>

      <ModelSwitcher
        opened={switcherOpen}
        settingsLink={settingsLink}
        onClose={() => setSwitcherOpen(false)}
        onSwitched={probeStatus}
      />
    </div>
  );
}

export interface AssistantDrawerProps extends AssistantPanelProps {
  opened: boolean;
  onClose: () => void;
  /**
   * Drawer width (px).
   */
  width?: number;
}

export function AssistantDrawer({
  opened,
  onClose,
  width = 560,
  ...panel
}: AssistantDrawerProps) {
  return (
    <Drawer
      keepMounted
      classNames={{ body: "drawboy-drawer-body", content: "drawboy-drawer-content" }}
      closeOnClickOutside={false}
      closeOnEscape={false}
      lockScroll={false}
      opened={opened}
      position="right"
      size={width}
      trapFocus={false}
      withCloseButton={false}
      withOverlay={false}
      onClose={onClose}
    >
      <AssistantPanel {...panel} />
    </Drawer>
  );
}
