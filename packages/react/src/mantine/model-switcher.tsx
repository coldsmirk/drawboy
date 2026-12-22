// The operator's default-model switcher: a modal listing every configured provider so an operator
// can flip which one answers by default without leaving the conversation. Selecting switches the
// deployment's active provider — for every user who has not picked another model — so it is
// operator territory: the switcher talks to the admin mount through an AdminClient the host
// hands over only to operators. Configuration itself (adding a provider, editing keys, the
// models offered to users) is the host's settings surface.

import type { AdminClient, ConfigResponse, ProviderConfig } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { Badge, Center, Loader, Modal, ScrollArea, Stack, Text, UnstyledButton } from "@mantine/core";
import { useEffect, useState } from "react";

import { useAssistant, useAssistantLocale } from "../context";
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
   * Called after a successful switch, for what else a host keeps of the default. The client's
   * status is read again without it: the picker and the gauge follow by themselves.
   */
  onSwitched?: () => void;
  /**
   * A slot linking to the host's settings surface (drawboy ships no admin panels); following it
   * closes the switcher.
   */
  settingsLink?: ReactNode;
}

/**
 * The operator's configuration, as far as it has been read.
 */
type Reading
  = | { stage: "reading" }
    | { stage: "unreadable" }
    | { stage: "read"; config: ConfigResponse };

/**
 * A switch the operator asked for.
 */
type Switch = "none" | "under_way" | "refused";

interface ProviderRowProps {
  provider: ProviderConfig;
  active: boolean;
  disabled: boolean;
  onPick: () => void;
}

function ProviderRow({
  provider,
  active,
  disabled,
  onPick
}: ProviderRowProps) {
  const locale = useAssistantLocale();
  // A configuration still missing what it needs can't be activated (the server rejects it) — mark it
  // instead of offering a failing switch.
  const gap = provider.missing === null
    ? null
    : {
        api_key: locale.modelSwitcherNeedsKey,
        endpoint: locale.modelSwitcherNeedsEndpoint,
        model: locale.modelSwitcherNeedsModel
      }[provider.missing];

  return (
    <UnstyledButton
      aria-current={active}
      className="drawboy-provider-row"
      disabled={disabled || gap !== null}
      onClick={onPick}
    >
      <IconCpu className="drawboy-tone-muted" size={16} />

      <div className="drawboy-provider-name">
        <Text fw={500} size="sm">
          {provider.label}
        </Text>

        <Text c="dimmed" className="drawboy-mono drawboy-truncate" size="xs">
          {provider.model}
        </Text>
      </div>

      {gap === null
        ? null
        : (
            <Badge color="yellow" size="sm" variant="light">
              {gap}
            </Badge>
          )}

      {active
        ? (
            <Text className="drawboy-shrink0" fw={500} size="xs">
              {locale.modelSwitcherActive}
            </Text>
          )
        : null}
    </UnstyledButton>
  );
}

// What the dialog holds, mounted with each opening: the configuration is read anew.
function Providers({
  admin,
  onClose,
  onSwitched
}: Pick<ModelSwitcherProps, "admin" | "onClose" | "onSwitched">) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const [reading, setReading] = useState<Reading>({ stage: "reading" });
  const [asked, setAsked] = useState<Switch>("none");

  useEffect(() => {
    let left = false;

    admin.fetchConfig().then(
      config => {
        if (!left) {
          setReading({ stage: "read", config });
        }
      },
      () => {
        if (!left) {
          setReading({ stage: "unreadable" });
        }
      }
    );

    return () => {
      left = true;
    };
  }, [admin]);

  async function switchTo(id: string): Promise<void> {
    setAsked("under_way");

    try {
      await admin.setState({ active: id });
    } catch {
      // The dialog stays open for another pick.
      setAsked("refused");

      return;
    }

    void client.refreshStatus();
    onSwitched?.();
    onClose();
  }

  if (reading.stage === "reading") {
    return (
      <Center py="md">
        <Loader aria-label={locale.modelSwitcherReading} role="status" size="sm" />
      </Center>
    );
  }

  if (reading.stage === "unreadable") {
    return (
      <Text c="red" role="status" size="sm">
        {locale.modelSwitcherUnreadable}
      </Text>
    );
  }

  const { providers, active } = reading.config;

  if (providers.length === 0) {
    return (
      <Text c="dimmed" size="sm">
        {locale.modelSwitcherEmpty}
      </Text>
    );
  }

  return (
    <>
      {asked === "refused"
        ? (
            <Text c="red" role="status" size="sm">
              {locale.modelSwitcherRefused}
            </Text>
          )
        : null}

      <ScrollArea.Autosize mah={360}>
        <Stack gap={6}>
          {providers.map(provider => (
            <ProviderRow
              key={provider.id}
              active={provider.id === active}
              disabled={asked === "under_way"}
              provider={provider}
              onPick={() => {
                if (provider.id === active) {
                  onClose();
                } else {
                  void switchTo(provider.id);
                }
              }}
            />
          ))}
        </Stack>
      </ScrollArea.Autosize>

      {asked === "under_way"
        ? (
            <Center>
              <Loader size="xs" />
            </Center>
          )
        : null}
    </>
  );
}

export function ModelSwitcher({
  admin,
  opened,
  onClose,
  onSwitched,
  settingsLink
}: ModelSwitcherProps) {
  const locale = useAssistantLocale();

  return (
    <Modal
      centered
      closeButtonProps={{ "aria-label": locale.dismiss }}
      opened={opened}
      size="md"
      title={locale.modelSwitcherTitle}
      onClose={onClose}
      {...dialogEscape(onClose)}
    >
      <Stack gap="sm">
        <Providers admin={admin} onClose={onClose} onSwitched={onSwitched} />

        {settingsLink
          ? (
              // Following the link leaves the switcher: a host routing in-page would otherwise
              // open its settings under a dialog still standing over them.
              <div onClickCapture={onClose}>
                {settingsLink}
              </div>
            )
          : null}
      </Stack>
    </Modal>
  );
}
