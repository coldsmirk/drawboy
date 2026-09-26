// The chat's one code surface: Mantine's CodeHighlight. Which highlighter runs is the HOST's
// choice — wrap the app in <CodeHighlightAdapterProvider adapter={...}> (shiki, highlight.js,
// or a custom adapter); without a provider Mantine's plainTextAdapter renders plain text with
// the same chrome (copy button, theme background). This package couples to no highlighter.

import type { ReactNode } from "react";

import { CodeHighlight } from "@mantine/code-highlight";
import { useEffect, useState } from "react";

import { useAssistantLocale } from "./context";

/**
 * The language every highlighter treats as plain text (shiki, highlight.js, Prism).
 */
const PLAIN = "text";

export interface CodeBlockProps {
  code: string;
  language?: string;
  maxHeight?: number;
  /**
   * Extra `CodeHighlightControl` buttons shown beside the copy button.
   */
  controls?: ReactNode[];
  /**
   * Marks code inside a still-streaming message: it stays expanded while the user watches it
   * grow, then folds on its own once the message settles (the reasoning disclosure's
   * convention) — and it is highlighted once, when it settles, rather than on every token.
   * Manual toggling works at any time — the effect only acts on transitions.
   */
  live?: boolean;
  /**
   * Shows the language name in a header strip (prose fences); the tool cards' JSON surfaces
   * skip it — their cards already label the content.
   */
  labeled?: boolean;
}

export function CodeBlock({
  code,
  language,
  maxHeight = 240,
  controls,
  live = false,
  labeled = false
}: CodeBlockProps) {
  const locale = useAssistantLocale();
  // Only long code collapses — CodeHighlight shows the expand affordance whenever the block is
  // collapsed, which would be noise on a snippet that already fits.
  const collapsible = code.split("\n").length > 12;
  const [expanded, setExpanded] = useState(live || !collapsible);

  useEffect(() => {
    setExpanded(live || !collapsible);
  }, [live, collapsible]);

  return (
    <CodeHighlight
      className="drawboy-code"
      code={code}
      collapseCodeLabel={locale.codeCollapse}
      controls={controls}
      copiedLabel={locale.codeCopied}
      copyLabel={locale.codeCopy}
      data-language={labeled && language ? language : undefined}
      expandCodeLabel={locale.codeExpand}
      expanded={expanded}
      language={live ? PLAIN : language}
      maxCollapsedHeight={maxHeight}
      withExpandButton={collapsible}
      onExpandedChange={setExpanded}
    />
  );
}

/**
 * A JSON value through the same chrome (the tool cards' input/output surface).
 */
export function JsonBlock({ value, maxHeight }: { value: unknown; maxHeight?: number }) {
  return (
    <CodeBlock
      code={JSON.stringify(value, null, 2) ?? "null"}
      language="json"
      maxHeight={maxHeight}
    />
  );
}

/**
 * A tool result summary: JSON when it parses (the usual case), raw text otherwise — both inside
 * the same code-block chrome.
 */
export function SummaryBlock({ summary, maxHeight = 200 }: { summary: string; maxHeight?: number }) {
  let parsed: unknown;
  let isJson = true;

  try {
    parsed = JSON.parse(summary);
  } catch {
    isJson = false;
  }

  return isJson
    ? <JsonBlock maxHeight={maxHeight} value={parsed} />
    : <CodeBlock code={summary} maxHeight={maxHeight} />;
}
