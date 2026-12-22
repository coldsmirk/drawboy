// A composer's toolbar of the host's own, in place of the kit's: the kit's parts given back — the
// model picker with an operator's way to the default model, the gauge — beside a control the kit
// knows nothing of.

import type { AdminClient } from "@coldsmirk/drawboy-core";

import { useAssistant } from "@coldsmirk/drawboy-react";
import { ContextGauge, ModelPicker, ModelSwitcher } from "@coldsmirk/drawboy-react/mantine";
import { Chip } from "@mantine/core";
import { useState } from "react";

export interface HostToolbarProps {
  admin: AdminClient;
  /**
   * Whether the open note goes along with each message, in its context.
   */
  withNote: boolean;
  onWithNote: (withNote: boolean) => void;
}

export function HostToolbar({
  admin,
  withNote,
  onWithNote
}: HostToolbarProps) {
  const client = useAssistant();
  const [switching, setSwitching] = useState(false);

  return (
    <>
      <ModelPicker onSwitchDefault={() => setSwitching(true)} />
      <ContextGauge />
      <Chip checked={withNote} size="xs" onChange={onWithNote}>Open note</Chip>

      <ModelSwitcher
        admin={admin}
        opened={switching}
        onClose={() => setSwitching(false)}
        onSwitched={() => {
          void client.refreshStatus();
        }}
      />
    </>
  );
}
