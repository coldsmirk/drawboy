// The composer-side model control: names the model the next message goes to. With more than one
// model on offer it opens a menu to pick another — the view's pick, which every later send goes
// to — and an operator's adds an entry opening the default-model switcher.

import type { ModelChoice } from "@coldsmirk/drawboy-core";

import { currentModel } from "@coldsmirk/drawboy-core";
import { Badge, Menu, Text, UnstyledButton } from "@mantine/core";
import clsx from "clsx";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { IconCheck, IconChevronDown, IconCpu } from "../icons";

export interface ModelPickerProps {
  /**
   * For an operator: opens the switcher for the deployment's default model.
   */
  onSwitchDefault?: () => void;
}

const NO_MODELS: ModelChoice[] = [];

// A label the operator left as the bare model id reads as one.
function labelClass(choice: ModelChoice): string {
  return clsx("drawboy-truncate", choice.label === choice.model && "drawboy-mono");
}

export function ModelPicker({ onSwitchDefault }: ModelPickerProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const models = useAssistantSelector(state => state.assistant?.models ?? NO_MODELS);
  const defaultModel = useAssistantSelector(state => state.assistant?.default_model ?? null);
  const current = useAssistantSelector(currentModel);

  if (current === null) {
    return null;
  }

  // Two providers may offer one model: then each says whose it is.
  const severalProviders = models.some(choice => choice.provider !== current.provider);

  const face = (
    <>
      <IconCpu className="drawboy-shrink0" size={13} />

      <Text c="dimmed" className={labelClass(current)} size="xs">
        {current.label}
      </Text>
    </>
  );

  if (models.length < 2) {
    return onSwitchDefault
      ? (
          <UnstyledButton
            aria-label={`${locale.modelSwitcherTitle}: ${current.label}`}
            className="drawboy-model-chip"
            onClick={onSwitchDefault}
          >
            {face}
          </UnstyledButton>
        )
      : <div className="drawboy-model-chip drawboy-model-chip-static">{face}</div>;
  }

  return (
    <Menu checkIcon={<IconCheck size={14} />} position="top-start" shadow="md" width={280}>
      <Menu.Target>
        <UnstyledButton aria-label={locale.modelPickerLabel(current.label)} className="drawboy-model-chip">
          {face}
          <IconChevronDown className="drawboy-shrink0 drawboy-tone-muted" size={12} />
        </UnstyledButton>
      </Menu.Target>

      <Menu.Dropdown>
        <Menu.RadioGroup value={current.id} onChange={id => client.selectModel(id)}>
          {models.map(choice => (
            <Menu.RadioItem
              key={choice.id}
              closeMenuOnClick
              value={choice.id}
              rightSection={choice.id === defaultModel
                ? (
                    <Badge size="xs" variant="light">
                      {locale.modelPickerDefault}
                    </Badge>
                  )
                : null}
            >
              <Text className={labelClass(choice)} size="sm">
                {choice.label}
              </Text>

              {severalProviders
                ? (
                    <Text c="dimmed" className="drawboy-truncate" size="xs">
                      {choice.provider_label}
                    </Text>
                  )
                : null}
            </Menu.RadioItem>
          ))}
        </Menu.RadioGroup>

        {onSwitchDefault
          ? (
              <>
                <Menu.Divider />

                <Menu.Item onClick={onSwitchDefault}>
                  {locale.modelSwitcherOpen}
                </Menu.Item>
              </>
            )
          : null}
      </Menu.Dropdown>
    </Menu>
  );
}
