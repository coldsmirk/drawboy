// The playground: its host's scenarios to pick from, the panel they play in, the ways a host may set
// it up, and the devtools beside it (always recording; the switch only shows them).

import type { Transport } from "@coldsmirk/drawboy-core";
import type { FenceRenderers, MarkdownOptions, ToolDisplay } from "@coldsmirk/drawboy-react";

import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider } from "@coldsmirk/drawboy-react";
import { AssistantDevtools, AssistantPanel } from "@coldsmirk/drawboy-react/mantine";
import { html } from "@coldsmirk/drawboy-react/mantine/html";
import { mermaid } from "@coldsmirk/drawboy-react/mantine/mermaid";
import { math } from "@coldsmirk/drawboy-react/math";
import {
  ActionIcon,
  Group,
  SegmentedControl,
  Select,
  Switch,
  Text,
  Tooltip,
  useComputedColorScheme,
  useMantineColorScheme
} from "@mantine/core";
import { useEffect, useState } from "react";

import { metricsRenderer } from "./metrics";
import { NEXT_QUESTIONS, ReplyFoot } from "./reply-foot";
import { HostToolbar } from "./toolbar";
import { CALLS, LANGUAGES } from "./tools";

// The playground shows every renderer the kit offers: diagrams, sandboxed previews and math. What may be
// asked next is the host's to draw, under the reply.
const FENCE_RENDERERS: FenceRenderers = {
  mermaid,
  html,
  [NEXT_QUESTIONS]: "hidden"
};
const MARKDOWN: MarkdownOptions = { math };
const DATA_RENDERERS = { metrics: metricsRenderer };

// The widths a host gives the panel: docked beside its page, and widened over it.
const WIDTHS = ["400", "760"] as const;

const DISPLAYS: Array<{ value: ToolDisplay; label: string }> = [
  { value: "grouped", label: "Calls grouped" },
  { value: "standalone", label: "Standalone" },
  { value: "hidden", label: "Hidden" }
];

// A transport owns its mount's base URL (the Vite proxy forwards /assistant to the playground host)
// and, in a real deployment, the request's authentication.
function transportAt(base: string): Transport {
  return (path, init) => fetch(`${base}${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  });
}

const client = createAssistantClient({ transport: transportAt("/assistant") });
// The playground's user is its operator too.
const admin = createAdminClient(transportAt("/assistant/admin"));

/**
 * One entry of `GET /playground/scenarios`: the host says what can be played, never this page.
 */
interface Scenario {
  id: string;
  label: string;
  description: string;
  hint: string;
}

// The host's scenarios; `null` while they are read, or where they could not be.
function useScenarios(): { catalog: Scenario[] | null; failed: boolean } {
  const [catalog, setCatalog] = useState<Scenario[] | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const controller = new AbortController();

    fetch("/playground/scenarios", { signal: controller.signal })
      .then(async response => await response.json() as { scenarios: Scenario[] })
      .then(body => setCatalog(body.scenarios))
      .catch(() => setFailed(!controller.signal.aborted));

    return () => controller.abort();
  }, []);

  return { catalog, failed };
}

/**
 * How the bench is set up.
 */
interface Bench {
  scenario: string;
  language: keyof typeof LANGUAGES;
  display: ToolDisplay;
  reasoning: boolean;
  hostToolbar: boolean;
  devtools: boolean;
  width: string;
}

const INITIAL: Bench = {
  scenario: "plain",
  language: "en",
  display: "grouped",
  reasoning: true,
  hostToolbar: false,
  devtools: false,
  width: "760"
};

interface BarProps {
  bench: Bench;
  onChange: (change: Partial<Bench>) => void;
}

function ScenarioPicker({ bench, onChange }: BarProps) {
  const { catalog, failed } = useScenarios();
  const scenario = catalog?.find(entry => entry.id === bench.scenario);

  return (
    <>
      <Select
        allowDeselect={false}
        aria-label="Scenario"
        className="playground-scenario"
        disabled={catalog === null}
        size="xs"
        value={bench.scenario}
        data={catalog?.map(entry => {
          return { value: entry.id, label: entry.label };
        })}
        onChange={value => onChange({ scenario: value ?? INITIAL.scenario })}
      />

      <Text c="dimmed" className="playground-hint" size="xs">
        {failed
          ? "The scenarios could not be read. Is the playground host running on 127.0.0.1:8940?"
          : scenario
            ? `${scenario.description} ${scenario.hint}`
            : "Reading the scenarios…"}
      </Text>
    </>
  );
}

function Settings({ bench, onChange }: BarProps) {
  const { setColorScheme } = useMantineColorScheme();
  const scheme = useComputedColorScheme("light");

  return (
    <Group className="playground-settings" gap="xs">
      <SegmentedControl
        aria-label="Calls"
        data={DISPLAYS}
        size="xs"
        value={bench.display}
        onChange={value => onChange({ display: value })}
      />

      <Switch checked={bench.reasoning} label="Reasoning" size="xs" onChange={event => onChange({ reasoning: event.currentTarget.checked })} />
      <Switch checked={bench.hostToolbar} label="Host toolbar" size="xs" onChange={event => onChange({ hostToolbar: event.currentTarget.checked })} />
      <Switch checked={bench.devtools} label="Devtools" size="xs" onChange={event => onChange({ devtools: event.currentTarget.checked })} />
      <SegmentedControl aria-label="Panel width" data={[...WIDTHS]} size="xs" value={bench.width} onChange={width => onChange({ width })} />

      <SegmentedControl
        aria-label="Language"
        data={[{ value: "en", label: "EN" }, { value: "zhCN", label: "中文" }]}
        size="xs"
        value={bench.language}
        onChange={language => onChange({ language })}
      />

      <Tooltip label={scheme === "dark" ? "Light scheme" : "Dark scheme"}>
        <ActionIcon aria-label="Toggle color scheme" variant="default" onClick={() => setColorScheme(scheme === "dark" ? "light" : "dark")}>
          {scheme === "dark" ? "☀" : "☾"}
        </ActionIcon>
      </Tooltip>
    </Group>
  );
}

export function App() {
  const [bench, setBench] = useState(INITIAL);
  const [withNote, setWithNote] = useState(true);
  const {
    locale,
    tools,
    suggestions
  } = LANGUAGES[bench.language];

  function change(patch: Partial<Bench>) {
    setBench(current => {
      return { ...current, ...patch };
    });
  }

  return (
    <AssistantProvider
      client={client}
      dataRenderers={DATA_RENDERERS}
      defaultTool={CALLS[bench.display]}
      fenceRenderers={FENCE_RENDERERS}
      locale={locale}
      markdown={MARKDOWN}
      showReasoning={bench.reasoning}
      tools={tools}
      getContext={() => {
        return { scenario: bench.scenario, note: withNote ? "Shopping list" : undefined };
      }}
    >
      <div className="playground-shell">
        <header className="playground-bar">
          <Text className="playground-name" fw={700}>drawboy playground</Text>
          <ScenarioPicker bench={bench} onChange={change} />
          <Settings bench={bench} onChange={change} />
        </header>

        <main className="playground-main">
          <div className="playground-panel" data-width={bench.width}>
            <AssistantPanel
              messageActions={message => <ReplyFoot message={message} />}
              suggestions={suggestions}
              toolbar={bench.hostToolbar ? <HostToolbar admin={admin} withNote={withNote} onWithNote={setWithNote} /> : undefined}
            />
          </div>

          <aside className="playground-devtools" hidden={!bench.devtools}>
            <AssistantDevtools />
          </aside>
        </main>
      </div>
    </AssistantProvider>
  );
}
