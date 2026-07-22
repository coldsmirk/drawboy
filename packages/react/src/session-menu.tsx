// The conversation history menu: list stored sessions, open one, delete idle ones.

import type { SessionSummary } from "@coldsmirk/drawboy-core";

import { ActionIcon, Group, Loader, Popover, ScrollArea, Stack, Text, Tooltip, UnstyledButton } from "@mantine/core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantState } from "./context";
import { IconHistory, IconTrash } from "./icons";

export function SessionMenu() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const { sessionId } = useAssistantState();
  const [opened, setOpened] = useState(false);
  const [sessions, setSessions] = useState<SessionSummary[] | null>(null);

  function refresh() {
    client
      .fetchSessions()
      .then(setSessions)
      .catch(() => setSessions([]));
  }

  function toggle() {
    setOpened(open => {
      const next = !open;

      if (next) {
        setSessions(null);
        refresh();
      }

      return next;
    });
  }

  return (
    <Popover
      opened={opened}
      position="bottom-end"
      shadow="md"
      width={360}
      onChange={setOpened}
    >
      <Popover.Target>
        <Tooltip label={locale.sessions}>
          <ActionIcon aria-label={locale.sessions} variant="subtle" onClick={toggle}>
            <IconHistory size={18} />
          </ActionIcon>
        </Tooltip>
      </Popover.Target>

      <Popover.Dropdown p="xs">
        {sessions === null && (
          <Group justify="center" p="sm">
            <Loader size="xs" />
          </Group>
        )}

        {sessions?.length === 0 && (
          <Text c="dimmed" p="sm" size="sm" ta="center">
            {locale.sessionsEmpty}
          </Text>
        )}

        {sessions !== null && sessions.length > 0 && (
          <ScrollArea.Autosize
            mah={320}
            offsetScrollbars="y"
            scrollbars="y"
            // Autosize gives the content layer `min-width: min-content`, so nowrap titles blow
            // it past the popover and break the truncation chain (horizontal scrollbar, rows
            // shifted out of view). Inline so it wins regardless of the host's CSS order.
            styles={{ content: { minWidth: "100%" } }}
          >
            <Stack gap={2}>
              {sessions.map(session => (
                <Group key={session.id} className="drawboy-session-row" gap={4} wrap="nowrap">
                  <UnstyledButton
                    aria-current={session.id === sessionId}
                    className="drawboy-session-open"
                    onClick={() => {
                      setOpened(false);
                      void client.openSession(session.id);
                    }}
                  >
                    <Text className="drawboy-truncate" size="sm">
                      {session.title}
                    </Text>
                  </UnstyledButton>

                  <Tooltip label={locale.deleteSession}>
                    <ActionIcon
                      aria-label={locale.deleteSession}
                      className="drawboy-session-delete"
                      color="red"
                      size="sm"
                      variant="subtle"
                      onClick={() => {
                        void client.deleteSession(session.id).then(refresh).catch(refresh);
                      }}
                    >
                      <IconTrash size={14} />
                    </ActionIcon>
                  </Tooltip>
                </Group>
              ))}
            </Stack>
          </ScrollArea.Autosize>
        )}
      </Popover.Dropdown>
    </Popover>
  );
}
