// The operator's default-model switcher: a modal listing every configured provider so an operator
// can flip which one answers by default without leaving the conversation. Selecting switches the
// deployment's active provider — for every user who has not picked another model — so it is
// operator territory: the switcher talks to the admin mount through an AdminClient the host
// hands over only to operators. Configuration itself (adding a provider, editing keys, the
// models offered to users) is the host's settings surface — only providers that already hold a
// config appear here.

import type { AdminClient, ConfigResponse } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { Badge, Group, Loader, Modal, ScrollArea, Stack, Text, UnstyledButton } from "@mantine/core";
import { useEffect, useState } from "react";

import { useAssistantLocale } from "../context";
import { IconCpu } from "../icons";
import { dialogEscape } from "./escape";

export interface ModelSwitcherProps {
  /**
   * The admin client (operators only).
   */
  admin: AdminClient;
  opened: boolean;
  onClose: () => void;
  /**
   * Called after a successful switch (hosts refresh their status probe here).
   */
  onSwitched?: () => void;
  /**
   * A slot linking to the host's settings surface (drawboy ships no admin panels); following it
   * closes the switcher.
   */
  settingsLink?: ReactNode;
}

export function ModelSwitcher({
  admin,
  opened,
  onClose,
  onSwitched,
  settingsLink
}: ModelSwitcherProps) {
  const locale = useAssistantLocale();
  const [config, setConfig] = useState<ConfigResponse | null>(null);
  const [switching, setSwitching] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!opened) {
      return;
    }

    let cancelled = false;

    setFailed(false);
    admin
      .fetchConfig()
      .then(response => {
        if (!cancelled) {
          setConfig(response);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setFailed(true);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [admin, opened]);

  const providers = config?.providers ?? [];
  const configs = config?.configs ?? {};
  const active = config?.active ?? null;
  // Only providers with a stored config are switchable here. Keep the catalog order so the
  // list is stable across switches.
  const entries = providers.flatMap(provider => {
    const stored = configs[provider.id];

    return stored === undefined ? [] : [{ provider, stored }];
  });

  function pick(id: string) {
    if (id === active) {
      onClose();

      return;
    }

    setSwitching(true);
    setFailed(false);
    admin
      .setState({ active: id })
      .then(response => {
        setConfig(response);
        onSwitched?.();
        onClose();
      })
      .catch(() => {
        // A refused switch keeps the modal open for another pick.
        setFailed(true);
      })
      .finally(() => {
        setSwitching(false);
      });
  }

  return (
    <Modal
      centered
      opened={opened}
      size="md"
      title={locale.modelSwitcherTitle}
      onClose={onClose}
      {...dialogEscape(onClose)}
    >
      <Stack gap="sm">
        {failed
          ? (
              <Text c="red" role="status" size="sm">
                {locale.modelSwitcherFailed}
              </Text>
            )
          : null}

        {entries.length === 0
          ? (
              <Text c="dimmed" size="sm">
                {locale.modelSwitcherEmpty}
              </Text>
            )
          : (
              <ScrollArea.Autosize mah={360}>
                <Stack gap={6}>
                  {entries.map(({ provider, stored }) => {
                    const isActive = provider.id === active;
                    const model = stored.model === "" ? provider.default_model : stored.model;
                    // A configuration still missing what it needs can't be activated (the
                    // server rejects it) — mark it instead of offering a failing switch.
                    const gap = stored.missing === null
                      ? null
                      : {
                          api_key: locale.modelSwitcherNeedsKey,
                          endpoint: locale.modelSwitcherNeedsEndpoint,
                          model: locale.modelSwitcherNeedsModel
                        }[stored.missing];

                    return (
                      <UnstyledButton
                        key={provider.id}
                        aria-current={isActive}
                        className="drawboy-provider-row"
                        disabled={switching || gap !== null}
                        onClick={() => pick(provider.id)}
                      >
                        <IconCpu className="drawboy-shrink0 drawboy-tone-muted" size={16} />

                        <div className="drawboy-provider-name">
                          <Text fw={500} size="sm">
                            {provider.label}
                          </Text>

                          <Text c="dimmed" className="drawboy-mono drawboy-truncate" size="xs">
                            {model}
                          </Text>
                        </div>

                        {gap === null
                          ? null
                          : (
                              <Badge color="yellow" size="sm" variant="light">
                                {gap}
                              </Badge>
                            )}

                        {isActive
                          ? (
                              <Text className="drawboy-shrink0" fw={500} size="xs">
                                {locale.modelSwitcherActive}
                              </Text>
                            )
                          : null}
                      </UnstyledButton>
                    );
                  })}
                </Stack>
              </ScrollArea.Autosize>
            )}

        {settingsLink
          ? (
              // Following the link leaves the switcher: a host routing in-page would otherwise
              // open its settings under a dialog still standing over them.
              <div onClickCapture={onClose}>
                {settingsLink}
              </div>
            )
          : null}

        {switching
          ? (
              <Group gap="xs" justify="center">
                <Loader size="xs" />
              </Group>
            )
          : null}
      </Stack>
    </Modal>
  );
}
