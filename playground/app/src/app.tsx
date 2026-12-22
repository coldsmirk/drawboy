// The playground shell: the host-served scenario picker (the mock director's dispatch key),
// assistant locale + color-scheme switches, custom-renderer registration, the formed panel —
// the whole protocol surface behind one dropdown — and the devtools beside it (always
// recording; the switch only shows them).

import type { Transport } from "@coldsmirk/drawboy-core";
import type { FenceRenderer, MarkdownOptions, ToolFace, ToolPartView, ToolRenderer } from "@coldsmirk/drawboy-react";

import { createAdminClient, createAssistantClient } from "@coldsmirk/drawboy-core";
import { AssistantProvider, locales } from "@coldsmirk/drawboy-react";
import { AssistantDevtools, AssistantPanel, ToolJson } from "@coldsmirk/drawboy-react/mantine";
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

import { metricsRenderer, noteStatsRenderer } from "./renderers";

// The playground shows every renderer the kit offers: diagrams, sandboxed previews and math.
const FENCE_RENDERERS: Record<string, FenceRenderer> = { mermaid, html };
const MARKDOWN: MarkdownOptions = { math };

// Every call's arguments and answer as they went over the wire, behind the bench's own switch: the
// kit draws them only where a host asks.
const WIRE_DETAIL: ToolRenderer = part => <ToolJson part={part} />;

// The widths a host gives the panel: docked beside its page, and widened over it.
const WIDTHS = ["400", "760"] as const;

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

function queryOf({ input }: ToolPartView): string {
  const { query } = (input ?? {}) as { query?: unknown };

  return typeof query === "string" ? query : "";
}

// How many entries the list `field` of a call's answer holds, said by `words`.
function countOf({ summary }: ToolPartView, field: string, words: (count: number) => string): string | null {
  const list = (JSON.parse(summary ?? "{}") as Record<string, unknown>)[field];

  return Array.isArray(list) ? words(list.length) : null;
}

// The host's tool registry, per assistant locale: what a call is doing, did and found in the
// host's words (list_notes, find_notes), a label alone (the en pack proves wire names can be
// relabelled too, not only translated), one custom icon (save_note; the rest fall back to the
// generic glyph or the built-ins' own), why an act failed (sync_remote), and one call the host
// draws whole (note_stats). ask_question and the memory tools carry no entry at all — their words
// and icons are the kit's locale defaults.
const TOOLS: Record<LocaleId, Record<string, ToolFace>> = {
  en: {
    list_notes: {
      label: "List notes",
      doing: "Listing the notes",
      done: "Listed the notes",
      result: part => countOf(part, "notes", count => `${count} found`)
    },
    find_notes: {
      label: "Search notes",
      doing: part => `Searching notes for “${queryOf(part)}”`,
      done: part => `Searched notes for “${queryOf(part)}”`,
      result: part => countOf(part, "notes", count => `${count} found`),
      criteria: "Titles, most recent first"
    },
    note_stats: { label: "Note stats", render: noteStatsRenderer },
    save_note: { label: "Save note", icon: SAVE_ICON },
    sync_remote: { label: "Sync to remote", failure: "The remote refused the connection." },
    web_search: {
      label: "Web search",
      doing: "Searching the web",
      done: "Searched the web"
    },
    stall: { label: "Stall (demo)" }
  },
  zhCN: {
    list_notes: {
      label: "查询笔记",
      doing: "正在查询笔记",
      done: "查询了笔记",
      result: part => countOf(part, "notes", count => `${count} 条`)
    },
    find_notes: {
      label: "查找笔记",
      doing: part => `正在查找“${queryOf(part)}”`,
      done: part => `查找了“${queryOf(part)}”`,
      result: part => countOf(part, "notes", count => `${count} 条`),
      criteria: "按标题查找，最近的在前"
    },
    note_stats: { label: "笔记统计", render: noteStatsRenderer },
    save_note: { label: "保存笔记", icon: SAVE_ICON },
    sync_remote: { label: "远端同步", failure: "远端拒绝了连接。" },
    web_search: {
      label: "网页搜索",
      doing: "正在搜索网页",
      done: "搜索了网页"
    },
    stall: { label: "挂起演示" }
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
  const [wire, setWire] = useState(false);
  const [width, setWidth] = useState<string>("760");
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
      toolDetail={wire ? WIRE_DETAIL : undefined}
      tools={TOOLS[localeId]}
      getContext={() => {
        return { scenario: scenarioId };
      }}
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

              <Switch
                checked={wire}
                label="Wire JSON"
                size="xs"
                onChange={event => setWire(event.currentTarget.checked)}
              />

              <SegmentedControl
                aria-label="Panel width"
                data={[...WIDTHS]}
                size="xs"
                value={width}
                onChange={setWidth}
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
          <div className="playground-panel" data-width={width}>
            <AssistantPanel
              admin={admin}
              suggestions={SUGGESTIONS[localeId]}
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
