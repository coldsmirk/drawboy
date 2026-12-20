// The playground shell: the host-served scenario picker (the mock director's dispatch key),
// assistant locale + color-scheme switches, custom-renderer registration, the formed panel —
// the whole protocol surface behind one dropdown — and the devtools beside it (always
// recording; the switch only shows them).

import type { Transport } from "@coldsmirk/drawboy-core";
import type { FenceRenderer, MarkdownOptions, ToolFace } from "@coldsmirk/drawboy-react";

import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantDevtools, AssistantPanel, AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import { html } from "@coldsmirk/drawboy-react/html";
import { math } from "@coldsmirk/drawboy-react/math";
import { mermaid } from "@coldsmirk/drawboy-react/mermaid";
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

import { metricsRenderer, noteStatsRenderer } from "./renderers";

// The playground shows every renderer the kit offers: diagrams, sandboxed previews and math.
const FENCE_RENDERERS: Record<string, FenceRenderer> = { mermaid, html };
const MARKDOWN: MarkdownOptions = { math };

// A transport owns its mount's base URL (the Vite proxy forwards /assistant to the playground
// host) and would own auth headers in a real deployment. The playground's user is its operator:
// the admin client lets the model chip switch providers.
function transportAt(base: string): Transport {
  return (path, init) => fetch(`${base}${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  });
}

const client = createAssistantClient({ transport: transportAt("/assistant") });
const admin = createAdminClient(transportAt("/assistant/admin"));

/**
 * One catalog entry from `GET /playground/scenarios`. The host is the single source of truth
 * for what can be exercised — the picker never hardcodes a scenario list.
 */
interface Scenario {
  id: string;
  label: string;
  description: string;
  hint: string;
}

type LocaleId = "en" | "zhCN";

const DATA_RENDERERS = { metrics: metricsRenderer };

// A host-authored icon (tabler device-floppy) proving any icon set plugs in — the panel
// normalizes size and color, so authored dimensions do not matter.
const SAVE_ICON = (
  <svg
    fill="none"
    stroke="currentColor"
    strokeLinecap="round"
    strokeLinejoin="round"
    strokeWidth={2}
    viewBox="0 0 24 24"
  >
    <path d="M6 4h10l4 4v10a2 2 0 0 1 -2 2h-12a2 2 0 0 1 -2 -2v-12a2 2 0 0 1 2 -2" />
    <path d="M10 14a2 2 0 1 0 4 0a2 2 0 1 0 -4 0" />
    <path d="M14 4l0 4l-6 0l0 -4" />
  </svg>
);

// The host's tool registry, per assistant locale: display names (the en pack proves wire names
// can be relabelled too, not only translated), one custom icon (save_note; the rest fall back
// to the generic glyph or the built-ins' own), and one replaced card face (note_stats). The
// memory tools carry no entry at all — their labels and icons are the kit's locale defaults.
const TOOLS: Record<LocaleId, Record<string, ToolFace>> = {
  en: {
    list_notes: { label: "List notes" },
    note_stats: { label: "Note stats", render: noteStatsRenderer },
    save_note: { label: "Save note", icon: SAVE_ICON },
    sync_remote: { label: "Sync to remote" },
    web_search: { label: "Web search" },
    stall: { label: "Stall (demo)" },
    ask_question: { label: "Ask you" }
  },
  zhCN: {
    list_notes: { label: "查询笔记" },
    note_stats: { label: "笔记统计", render: noteStatsRenderer },
    save_note: { label: "保存笔记", icon: SAVE_ICON },
    sync_remote: { label: "远端同步" },
    web_search: { label: "网页搜索" },
    stall: { label: "挂起演示" },
    ask_question: { label: "向您提问" }
  }
};

const SUGGESTIONS: Record<LocaleId, string[]> = {
  en: ["Run the selected scenario", "What notes exist?"],
  zhCN: ["跑一下当前选中的场景", "现在有哪些笔记？"]
};

export function App() {
  const [catalog, setCatalog] = useState<Scenario[]>([]);
  const [catalogError, setCatalogError] = useState(false);
  const [scenarioId, setScenarioId] = useState("plain");
  const [localeId, setLocaleId] = useState<LocaleId>("zhCN");
  const [devtools, setDevtools] = useState(false);
  const { setColorScheme } = useMantineColorScheme();
  const scheme = useComputedColorScheme("light");

  useEffect(() => {
    const controller = new AbortController();

    fetch("/playground/scenarios", { signal: controller.signal })
      .then(async response => await response.json() as { scenarios: Scenario[] })
      .then(body => {
        setCatalog(body.scenarios);
      })
      .catch(() => {
        if (!controller.signal.aborted) {
          setCatalogError(true);
        }
      });

    return () => {
      controller.abort();
    };
  }, []);

  const scenario = catalog.find(entry => entry.id === scenarioId);

  return (
    <AssistantProvider
      client={client}
      dataRenderers={DATA_RENDERERS}
      fenceRenderers={FENCE_RENDERERS}
      locale={locales[localeId]}
      markdown={MARKDOWN}
      tools={TOOLS[localeId]}
    >
      <div className="playground-shell">
        <header className="playground-bar">
          <Group gap="sm" justify="space-between" wrap="wrap">
            <Group gap="sm" wrap="nowrap">
              <Text className="drawboy-nowrap" fw={700}>
                drawboy playground
              </Text>

              <Select
                allowDeselect={false}
                aria-label="Scenario"
                data={catalog.map(entry => { return { value: entry.id, label: entry.label }; })}
                disabled={catalog.length === 0}
                size="xs"
                value={scenarioId}
                w={240}
                onChange={value => setScenarioId(value ?? "plain")}
              />
            </Group>

            <Group gap="xs" wrap="nowrap">
              <Switch
                checked={devtools}
                label="Devtools"
                size="xs"
                onChange={event => setDevtools(event.currentTarget.checked)}
              />

              <SegmentedControl
                data={[{ value: "en", label: "EN" }, { value: "zhCN", label: "中文" }]}
                size="xs"
                value={localeId}
                onChange={value => setLocaleId(value === "en" ? "en" : "zhCN")}
              />

              <Tooltip label={scheme === "dark" ? "Light scheme" : "Dark scheme"}>
                <ActionIcon
                  aria-label="Toggle color scheme"
                  variant="default"
                  onClick={() => setColorScheme(scheme === "dark" ? "light" : "dark")}
                >
                  {scheme === "dark" ? "☀" : "☾"}
                </ActionIcon>
              </Tooltip>
            </Group>
          </Group>

          <Text c="dimmed" size="xs">
            {catalogError
              ? "Scenario catalog unavailable — is the playground host running on 127.0.0.1:8940?"
              : scenario
                ? `${scenario.description} — ${scenario.hint}`
                : "Loading the scenario catalog…"}
          </Text>
        </header>

        <main className="playground-main">
          <div className="playground-panel">
            <AssistantPanel
              admin={admin}
              suggestions={SUGGESTIONS[localeId]}
              getContext={() => {
                return { scenario: scenarioId };
              }}
            />
          </div>

          <aside className="playground-devtools" hidden={!devtools}>
            <AssistantDevtools />
          </aside>
        </main>
      </div>
    </AssistantProvider>
  );
}
