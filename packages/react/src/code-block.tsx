// The chat's one code surface: a fenced block with a pluggable highlighter slot. The default is
// an honest <pre> — the package hard-depends on no highlighter; hosts inject one through
// <AssistantProvider highlightCode={...}> (shiki, prism, anything returning markup).

import { ScrollArea } from "@mantine/core";

import { useAssistantUi } from "./context";

export interface CodeBlockProps {
  code: string;
  language?: string;
  maxHeight?: number;
}

export function CodeBlock({
  code,
  language,
  maxHeight = 240
}: CodeBlockProps) {
  const { highlightCode } = useAssistantUi();
  const highlighted = highlightCode?.(code, language);

  return (
    <ScrollArea.Autosize className="drawboy-code" mah={maxHeight}>
      {highlighted ?? (
        <pre className="drawboy-code-plain" data-language={language}>
          <code>{code}</code>
        </pre>
      )}
    </ScrollArea.Autosize>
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
