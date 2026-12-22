// The conversation history menu: the user's stored sessions page by page (most recently active
// first), open one, delete an idle one — deletion asks for a second click, since it cannot be
// undone. A list that failed to load says so rather than posing as empty.

import type { SessionSummary } from "@coldsmirk/drawboy-core";

import { ActionIcon, Button, Group, Loader, Popover, ScrollArea, Stack, Text, Tooltip, UnstyledButton } from "@mantine/core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { IconHistory, IconTrash } from "../icons";

/**
 * Sessions per page.
 */
const PAGE_SIZE = 30;

interface Page {
  sessions: SessionSummary[];
  next: string | null;
}

export function SessionMenu() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const sessionId = useAssistantSelector(state => state.sessionId);
  const [opened, setOpened] = useState(false);
  const [page, setPage] = useState<Page | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  // The session whose delete awaits its confirming click.
  const [armed, setArmed] = useState<string | null>(null);

  function load(cursor?: string) {
    setLoading(true);
    setFailed(false);
    client
      .fetchSessions(cursor, PAGE_SIZE)
      .then(list => {
        setPage(current => {
          return {
            sessions: cursor === undefined || current === null ? list.sessions : [...current.sessions, ...list.sessions],
            next: list.next_cursor
          };
        });
      })
      .catch(() => setFailed(true))
      .finally(() => setLoading(false));
  }

  function open() {
    setOpened(true);
    setPage(null);
    setArmed(null);
    load();
  }

  function remove(id: string) {
    if (armed !== id) {
      setArmed(id);

      return;
    }

    setArmed(null);
    void client.deleteSession(id).then(outcome => {
      if (outcome === "deleted") {
        setPage(current => current && { ...current, sessions: current.sessions.filter(session => session.id !== id) });
      }
    });
  }

  return (
    <Popover
      opened={opened}
      position="bottom-end"
      shadow="md"
      width={360}
      onChange={next => {
        if (next) {
          open();
        } else {
          setOpened(false);
        }
      }}
    >
      <Popover.Target>
        <Tooltip label={locale.sessions}>
          <ActionIcon
            aria-expanded={opened}
            aria-label={locale.sessions}
            variant="subtle"
            onClick={() => {
              if (opened) {
                setOpened(false);
              } else {
                open();
              }
            }}
          >
            <IconHistory size={18} />
          </ActionIcon>
        </Tooltip>
      </Popover.Target>

      <Popover.Dropdown p="xs">
        {page === null && loading
          ? (
              <Group justify="center" p="sm">
                <Loader size="xs" />
              </Group>
            )
          : null}

        {failed
          ? (
              <Stack align="center" gap={6} p="sm">
                <Text c="dimmed" size="sm">
                  {locale.sessionsFailed}
                </Text>

                <Button size="compact-xs" variant="light" onClick={() => load(page?.next ?? undefined)}>
                  {locale.sessionsRetry}
                </Button>
              </Stack>
            )
          : null}

        {page?.sessions.length === 0 && !failed
          ? (
              <Text c="dimmed" p="sm" size="sm" ta="center">
                {locale.sessionsEmpty}
              </Text>
            )
          : null}

        {page !== null && page.sessions.length > 0
          ? (
              <ScrollArea.Autosize
                mah={320}
                offsetScrollbars="y"
                scrollbars="y"
                // Autosize gives the content layer `min-width: min-content`, so nowrap titles
                // blow it past the popover and break the truncation chain (horizontal
                // scrollbar, rows shifted out of view). Inline so it wins regardless of the
                // host's CSS order.
                styles={{ content: { minWidth: "100%" } }}
              >
                <Stack gap={2}>
                  {page.sessions.map(session => (
                    <Group key={session.id} className="drawboy-session-row" gap={4} wrap="nowrap">
                      <UnstyledButton
                        aria-current={session.id === sessionId}
                        className="drawboy-session-open"
                        onClick={() => {
                          setOpened(false);

                          // The open conversation stays as it is (a running reply included).
                          if (session.id !== sessionId) {
                            void client.openSession(session.id);
                          }
                        }}
                      >
                        <Group gap={6} wrap="nowrap">
                          <Text className="drawboy-truncate" size="sm">
                            {session.title ?? locale.sessionUntitled}
                          </Text>

                          {session.turn_active
                            ? (
                                <Tooltip label={locale.sessionRunning}>
                                  <Loader aria-label={locale.sessionRunning} className="drawboy-shrink0" size={10} />
                                </Tooltip>
                              )
                            : null}
                        </Group>
                      </UnstyledButton>

                      <Tooltip label={armed === session.id ? locale.confirmDelete : locale.deleteSession}>
                        <ActionIcon
                          aria-label={armed === session.id ? locale.confirmDelete : locale.deleteSession}
                          className="drawboy-session-delete"
                          color="red"
                          data-armed={armed === session.id || undefined}
                          disabled={session.turn_active}
                          size="sm"
                          variant={armed === session.id ? "filled" : "subtle"}
                          onClick={() => remove(session.id)}
                        >
                          <IconTrash size={14} />
                        </ActionIcon>
                      </Tooltip>
                    </Group>
                  ))}

                  {page.next !== null && !failed
                    ? (
                        <Button
                          fullWidth
                          loading={loading}
                          size="compact-xs"
                          variant="subtle"
                          onClick={() => load(page.next ?? undefined)}
                        >
                          {locale.sessionsMore}
                        </Button>
                      )
                    : null}
                </Stack>
              </ScrollArea.Autosize>
            )
          : null}
      </Popover.Dropdown>
    </Popover>
  );
}
