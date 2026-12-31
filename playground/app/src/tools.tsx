// What the playground says of its host's tools: a face per tool, in both languages of the bench, and
// the ways a host may have the calls stand. The tools drawboy brings (ask_question, the memory's)
// have none here: their words and icons are the kit's.

import type { AssistantLocale, ToolCallProps, ToolDisplay, ToolFace } from "@coldsmirk/drawboy-react";

import { en, zhCN } from "@coldsmirk/drawboy-react";
import { ToolJson } from "@coldsmirk/drawboy-react/mantine";
import { Badge, Group, Text } from "@mantine/core";

// An icon of the host's own (tabler device-floppy): any set plugs in, and the size and color it was
// drawn at do not matter.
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

function queryOf({ call }: ToolCallProps): string {
  const { query } = (call.input ?? {}) as { query?: unknown };

  return typeof query === "string" ? query : "";
}

// How many notes a search came back with, said by `words`.
function found(words: (count: number) => string) {
  return ({ call }: ToolCallProps): string | null => call.state === "output_available"
    ? words((call.output as { notes: unknown[] }).notes.length)
    : null;
}

/**
 * A call the host draws whole, in a place of its own.
 */
function NoteStats({ call }: ToolCallProps) {
  const done = call.state === "output_available";

  return (
    <Group className="playground-note-stats" gap="xs" wrap="nowrap">
      <Badge color={done ? "teal" : "gray"} size="sm" variant="light">note_stats</Badge>
      <Text c="dimmed" size="sm">{done ? `${(call.output as { count: number }).count} notes` : "Counting…"}</Text>
    </Group>
  );
}

const ENGLISH: Record<string, ToolFace> = {
  list_notes: {
    label: "List notes",
    doing: "Listing the notes",
    done: "Listed the notes",
    result: found(count => `${count} found`)
  },
  find_notes: {
    label: "Search notes",
    subject: queryOf,
    doing: props => `Searching notes for “${queryOf(props)}”`,
    done: props => `Searched notes for “${queryOf(props)}”`,
    result: found(count => `${count} found`),
    description: "Titles, most recent first"
  },
  note_stats: { label: "Note stats", render: NoteStats },
  save_note: { label: "Save note", icon: SAVE_ICON },
  sync_remote: {
    label: "Sync to remote",
    description: ({ call }) => call.state === "output_error" ? "The remote refused the connection." : null
  },
  web_search: {
    label: "Web search",
    doing: "Searching the web",
    done: "Searched the web"
  },
  draw_notes: {
    label: "Draw notes",
    doing: "Drawing the notes by month",
    done: "Drew the notes by month"
  },
  stall: { label: "Stall (demo)" }
};

const CHINESE: Record<string, ToolFace> = {
  list_notes: {
    label: "查询笔记",
    doing: "正在查询笔记",
    done: "查询了笔记",
    result: found(count => `${count} 条`)
  },
  find_notes: {
    label: "查找笔记",
    subject: queryOf,
    doing: props => `正在查找“${queryOf(props)}”`,
    done: props => `查找了“${queryOf(props)}”`,
    result: found(count => `${count} 条`),
    description: "按标题查找，最近的在前"
  },
  note_stats: { label: "笔记统计", render: NoteStats },
  save_note: { label: "保存笔记", icon: SAVE_ICON },
  sync_remote: {
    label: "远端同步",
    description: ({ call }) => call.state === "output_error" ? "远端拒绝了连接。" : null
  },
  web_search: {
    label: "网页搜索",
    doing: "正在搜索网页",
    done: "搜索了网页"
  },
  draw_notes: {
    label: "绘制图表",
    doing: "正在绘制每月笔记数",
    done: "绘制了每月笔记数"
  },
  stall: { label: "挂起演示" }
};

/**
 * One language of the bench: the kit's words, the host's for its tools, and prompts to begin with.
 */
export interface Language {
  locale: AssistantLocale;
  tools: Record<string, ToolFace>;
  suggestions: string[];
}

export const LANGUAGES = {
  en: {
    locale: en,
    tools: ENGLISH,
    suggestions: ["Run the selected scenario", "What notes are there?"]
  },
  zhCN: {
    locale: zhCN,
    tools: CHINESE,
    suggestions: ["运行当前选中的场景", "现在有哪些笔记？"]
  }
} satisfies Record<string, Language>;

/**
 * The ways the bench has every call stand that its tool's own face says nothing of.
 */
export const CALLS: Record<ToolDisplay, ToolFace> = {
  grouped: { display: "grouped" },
  standalone: { display: "standalone", detail: ToolJson },
  hidden: { display: "hidden" }
};
