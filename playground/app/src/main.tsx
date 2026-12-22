import type { CodeHighlightAdapter } from "@mantine/code-highlight";

import { CodeHighlightAdapterProvider, stripShikiCodeBlocks } from "@mantine/code-highlight";
import { MantineProvider } from "@mantine/core";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./app";

import "@mantine/core/styles.css";
import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/mantine/styles.css";
import "@coldsmirk/drawboy-react/math.css";
import "./app.css";

async function loadShiki() {
  const { createHighlighter } = await import("shiki");
  // Shiki's bundled `mermaid` grammar is the markdown-INJECTION variant of
  // bpruitt-goddard/vscode-mermaid-syntax-highlight — standalone mermaid source never enters
  // its fence-anchored rules, so every diagram tokenizes as one unstyled run. The vendored
  // grammar is the same extension's compiled standalone `source.mermaid` (MIT, © 2018 Brian
  // Pruitt-Goddard), which actually highlights.
  const { default: mermaidGrammar } = await import("./mermaid.tmLanguage.json");

  return await createHighlighter({
    langs: [
      "typescript",
      "tsx",
      "javascript",
      "jsx",
      "json",
      "bash",
      "sql",
      "rust",
      "python",
      "go",
      "java",
      "c",
      "cpp",
      "csharp",
      "kotlin",
      "swift",
      "php",
      "ruby",
      "html",
      "css",
      "scss",
      "yaml",
      "toml",
      "xml",
      "dockerfile",
      "diff",
      "markdown",
      { ...mermaidGrammar, name: "mermaid" }
    ],
    themes: ["catppuccin-latte", "catppuccin-macchiato"]
  });
}

// The playground plays the host's role: the assistant package renders CodeHighlight, and the
// HOST decides which highlighter backs it (shiki here; loaded lazily by the adapter). A custom
// adapter instead of createShikiAdapter because that one calls codeToHtml unguarded and shiki
// THROWS on languages it has not loaded — a model can fence anything, so unknown languages must
// fall back to plain text (isHighlighted: false renders as escaped children) instead of
// crashing the transcript.
const shikiAdapter: CodeHighlightAdapter = {
  loadContext: loadShiki,
  getHighlighter: context => {
    if (!context) {
      return ({ code }) => {
        return { highlightedCode: code, isHighlighted: false };
      };
    }

    return ({
      code,
      language,
      colorScheme
    }) => {
      try {
        return {
          isHighlighted: true,
          highlightedCode: stripShikiCodeBlocks(context.codeToHtml(code, {
            lang: language ?? "text",
            theme: colorScheme === "dark" ? "catppuccin-macchiato" : "catppuccin-latte"
          }))
        };
      } catch {
        return { highlightedCode: code, isHighlighted: false };
      }
    };
  }
};

const root = document.querySelector("#root");

if (root) {
  createRoot(root).render(
    <StrictMode>
      <MantineProvider defaultColorScheme="auto">
        <CodeHighlightAdapterProvider adapter={shikiAdapter}>
          <App />
        </CodeHighlightAdapterProvider>
      </MantineProvider>
    </StrictMode>
  );
}
