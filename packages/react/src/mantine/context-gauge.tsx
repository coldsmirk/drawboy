// The context gauge: an SVG ring with its figure beside it showing window occupancy, opening a
// compact-confirm popover. The window is the picked model's — what the next turn runs on — so
// picking a smaller model shows how full the conversation would be there. Quiet under 60%, warm
// between 60–85%, alarmed above. The figure is what keeps a nearly empty ring from reading as a
// spinner (a compaction's own loader takes its place). The gauge must stay a gauge even when
// compaction is unavailable (mid-turn): `disabled` would repaint it, so the chip merely goes
// inert instead.

import { currentModel } from "@coldsmirk/drawboy-core";
import { Button, Group, Loader, Popover, Stack, Text, Tooltip, UnstyledButton } from "@mantine/core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantSelector, useTurnOptions } from "../context";
import { IconCompress } from "../icons";

function formatTokens(count: number): string {
  if (count >= 1_000_000) {
    return `${(count / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  }

  if (count >= 1000) {
    return `${Math.round(count / 1000)}k`;
  }

  return String(count);
}

export function ContextGauge() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const usage = useAssistantSelector(state => state.usage);
  const contextWindow = useAssistantSelector(state => currentModel(state)?.context_window ?? null);
  // Compaction is offered on an idle, stored conversation.
  const interactive = useAssistantSelector(state => state.sessionId !== null && state.status === "idle");
  // The spinner covers both compaction shapes: the streaming turn's auto-fold (view state) and
  // this session's manual request (session-keyed gate).
  const folding = useAssistantSelector(state => state.compacting
    || (state.compactingSession !== null && state.compactingSession === state.sessionId));
  const turnOptions = useTurnOptions();
  const [popover, setPopover] = useState<"closed" | "confirm" | "unchanged">("closed");

  async function compact() {
    const { sessionId } = client.getState();

    setPopover("closed");

    // Said only of the conversation it was asked for.
    if (await client.compactSession(turnOptions()) === "unchanged" && client.getState().sessionId === sessionId) {
      setPopover("unchanged");
    }
  }

  if (folding) {
    return (
      <Tooltip label={locale.compacting}>
        <Loader size={16} />
      </Tooltip>
    );
  }

  if (!usage) {
    return null;
  }

  const max = contextWindow ?? usage.max;
  const percent = Math.min(100, Math.round((usage.used / Math.max(1, max)) * 100));
  const tone = percent >= 85 ? "alarm" : percent >= 60 ? "warm" : "calm";
  const radius = 6.5;
  const circumference = 2 * Math.PI * radius;
  const label = locale.contextGauge(
    formatTokens(usage.used),
    formatTokens(max),
    percent,
    usage.source === "estimated"
  ) + (interactive ? locale.contextGaugeCompactHint : "");

  return (
    <Popover opened={popover !== "closed"} position="top" shadow="md" width={240} onChange={opened => setPopover(opened ? "confirm" : "closed")}>
      <Popover.Target>
        <Tooltip label={label}>
          <UnstyledButton
            aria-disabled={interactive ? undefined : true}
            aria-label={label}
            className="drawboy-gauge"
            onClick={() => {
              if (interactive) {
                setPopover(shown => shown === "closed" ? "confirm" : "closed");
              }
            }}
          >
            <svg aria-hidden height={18} viewBox="0 0 18 18" width={18}>
              <circle
                className="drawboy-gauge-track"
                cx={9}
                cy={9}
                fill="none"
                r={radius}
                strokeWidth={2.5}
              />

              <circle
                className={`drawboy-gauge-arc drawboy-gauge-${tone}`}
                cx={9}
                cy={9}
                fill="none"
                r={radius}
                strokeDasharray={`${(percent / 100) * circumference} ${circumference}`}
                strokeLinecap="round"
                strokeWidth={2.5}
                transform="rotate(-90 9 9)"
              />
            </svg>

            {/* One word, as the name it stands in says it: a figure split across text nodes is read
                apart, and its name would no longer hold what the eye reads (WCAG 2.5.3). */}
            <span aria-hidden className="drawboy-gauge-figure">{`${percent}%`}</span>
          </UnstyledButton>
        </Tooltip>
      </Popover.Target>

      <Popover.Dropdown>
        {popover === "unchanged"
          ? <Text role="status" size="sm">{locale.compactUnchanged}</Text>
          : (
              <Stack gap="xs">
                <Text size="sm">{locale.compactExplanation}</Text>

                <Group justify="flex-end">
                  <Button
                    leftSection={<IconCompress size={14} />}
                    size="xs"
                    onClick={() => {
                      void compact();
                    }}
                  >
                    {locale.compactNow}
                  </Button>
                </Group>
              </Stack>
            )}
      </Popover.Dropdown>
    </Popover>
  );
}
