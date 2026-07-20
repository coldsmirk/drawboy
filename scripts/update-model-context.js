// Generate a slimmed-down model context-window table from LiteLLM's
// model_prices_and_context_window.json, writing to crates/drawboy/src/model-context-windows.json
// (embedded into the crate via include_str! — see crates/drawboy/src/model.rs).
//
// Tradeoff: include every chat-type model (mode = chat / responses), but keep only three fields —
// {modelKey: [max_input_tokens, max_output_tokens, supports_vision?]}, where the third element is
// written as 1 only when the model supports image input, to save space. Pricing and multimedia
// model fields are dead weight here; dropping them shrinks ~1.5MB to about 110KB without losing
// a single model.
//
// Usage: node scripts/update-model-context.js [local JSON path]
//        Without an argument, download the latest version from GitHub (requires network).

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const SOURCE_URL
  = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const OUT_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  "../crates/drawboy/src/model-context-windows.json"
);

async function loadSource() {
  const [localPath] = process.argv.slice(2);

  if (localPath) {
    return JSON.parse(readFileSync(localPath, "utf-8"));
  }

  const res = await fetch(SOURCE_URL);

  if (!res.ok) {
    throw new Error(`download failed: ${res.status}`);
  }

  return await res.json();
}

const source = await loadSource();
const out = {};
let kept = 0;

for (const [key, value] of Object.entries(source)) {
  if (typeof value !== "object" || value === null) {
    continue;
  }

  // Keep only chat-type models (responses are chat entries under OpenAI's newer API).
  if (value.mode !== "chat" && value.mode !== "responses") {
    continue;
  }

  const maxInput = value.max_input_tokens ?? value.max_tokens;

  if (typeof maxInput !== "number" || maxInput <= 0) {
    continue;
  }

  const maxOutput = value.max_output_tokens ?? value.max_tokens;
  const entry = [maxInput, typeof maxOutput === "number" && maxOutput > 0 ? maxOutput : 0];

  if (value.supports_vision === true) {
    entry.push(1);
  }

  out[key] = entry;
  kept += 1;
}

// Sanity guard: if the source data is wrong (e.g. mistakenly feeding the slimmed output file as
// input) no models are collected at all, and we must never overwrite the existing artifact with
// an empty table.
if (kept === 0) {
  throw new Error("no chat models found in source — wrong input file?");
}

const json = JSON.stringify(out);
writeFileSync(OUT_PATH, json);
console.log(`kept ${kept} chat models, ${(json.length / 1024).toFixed(0)} KB -> ${OUT_PATH}`);
