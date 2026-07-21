// The playground shell: the host-served scenario picker (the mock director's dispatch key),
// assistant locale + color-scheme switches, custom-renderer registration, and the formed panel
// — the whole protocol surface behind one dropdown.

import { createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantPanel, AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import {
  ActionIcon,
  Group,
  SegmentedControl,
  Select,
  Text,
  Tooltip,
  useComputedColorScheme,
  useMantineColorScheme
} from "@mantine/core";
import { useEffect, useState } from "react";

import { metricsRenderer, noteStatsRenderer } from "./renderers";

// The transport owns the base URL (the Vite proxy forwards /assistant to the playground host)
// and would own auth headers in a real deployment.
const client = createAssistantClient({
  transport: (path, init) => fetch(`/assistant${path}`, {
    method: init.method,
    headers: init.body === undefined ? undefined : { "content-type": "application/json" },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
    signal: init.signal
  })
});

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

const TOOL_RENDERERS = { note_stats: noteStatsRenderer };
const DATA_RENDERERS = { metrics: metricsRenderer };

// Host-style display names for the demo tools, per assistant locale (the en pack proves wire
// names can be relabelled too, not only translated).
const TOOL_LABELS: Record<LocaleId, Record<string, string>> = {
  en: {
    list_notes: "List notes",
    note_stats: "Note stats",
    save_note: "Save note",
    sync_remote: "Sync to remote",
    web_search: "Web search",
    stall: "Stall (demo)",
    ask_question: "Ask you"
  },
  zhCN: {
    list_notes: "查询笔记",
    note_stats: "笔记统计",
    save_note: "保存笔记",
    sync_remote: "远端同步",
    web_search: "网页搜索",
    stall: "挂起演示",
    ask_question: "向你提问"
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
      locale={locales[localeId]}
      toolLabels={TOOL_LABELS[localeId]}
      toolRenderers={TOOL_RENDERERS}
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
              suggestions={SUGGESTIONS[localeId]}
              getContext={() => {
                return { scenario: scenarioId };
              }}
            />
          </div>
        </main>
      </div>
    </AssistantProvider>
  );
}
