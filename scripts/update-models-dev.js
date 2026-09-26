// Generate a slimmed-down provider model catalog from Models.dev's api.json, writing to
// crates/drawboy/src/models-dev.json (embedded into the crate via include_str! — see
// crates/drawboy/src/catalog.rs, which also refreshes the same data from models.dev at
// runtime; this snapshot is the offline/air-gapped floor, not the live source).
//
// Tradeoff: keep only the providers the assistant can talk to, and per model only the fields the
// backend consumes — name, release_date, limit.{context,output} (the window and the output cap
// every request is clamped to), modalities.{input,output}, the reasoning flag + reasoning_options
// (the request-side thinking parameters), tool_call (picker admission — every turn sends tools),
// temperature (whether the model accepts one), and cost (list prices, with prompt-size tiers, for
// usage cost estimates). The other 160 providers and every other field are dead weight here;
// trimming shrinks ~3.2MB to a few tens of KB.
//
// Usage: node scripts/update-models-dev.js [local JSON path]
//        Without an argument, download the latest version from models.dev (requires network).

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const SOURCE_URL = "https://models.dev/api.json";
const OUT_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  "../crates/drawboy/src/models-dev.json"
);

// Must match the `catalog_id`s declared in crates/drawboy/src/provider.rs.
const PROVIDERS = ["openai", "anthropic", "deepseek", "minimax", "zai"];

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

// One rate card: input/output are required, the cache prices optional (absent = billed at the
// input price).
function trimRates(rates) {
  if (typeof rates?.input !== "number" || typeof rates?.output !== "number") {
    return null;
  }

  const trimmed = { input: rates.input, output: rates.output };

  if (typeof rates.cache_read === "number") {
    trimmed.cache_read = rates.cache_read;
  }

  if (typeof rates.cache_write === "number") {
    trimmed.cache_write = rates.cache_write;
  }

  return trimmed;
}

// List prices per million tokens, with the prompt-size tiers models.dev lists under `tiers`
// (`{tier: {type: "context", size}}`) or, for older entries, the single `context_over_200k` card.
function trimCost(cost) {
  const base = trimRates(cost);

  if (base === null) {
    return null;
  }

  let tiers = (cost.tiers ?? [])
    .filter(tier => tier?.tier?.type === "context" && typeof tier.tier.size === "number")
    .map(tier => { return { above_prompt_tokens: tier.tier.size, ...trimRates(tier) }; })
    .filter(tier => typeof tier.input === "number");

  if (tiers.length === 0 && trimRates(cost.context_over_200k) !== null) {
    tiers = [{ above_prompt_tokens: 200_000, ...trimRates(cost.context_over_200k) }];
  }

  tiers.sort((a, b) => a.above_prompt_tokens - b.above_prompt_tokens);

  return tiers.length > 0 ? { ...base, tiers } : base;
}

const source = await loadSource();
const out = {};
let kept = 0;

for (const providerId of PROVIDERS) {
  const models = source[providerId]?.models;

  if (typeof models !== "object" || models === null) {
    throw new Error(`provider '${providerId}' missing from source — wrong input file?`);
  }

  const trimmed = {};

  for (const [id, model] of Object.entries(models)) {
    trimmed[id] = {
      name: model.name ?? id,
      release_date: model.release_date ?? null,
      reasoning: model.reasoning ?? false,
      // Kept only for the `effort`-type option's value list (the settable reasoning levels,
      // ascending); the crate derives each model's highest level from it.
      reasoning_options: (model.reasoning_options ?? [])
        .filter(option => option.type === "effort")
        .map(option => { return { type: "effort", values: option.values ?? [] }; }),
      limit: {
        context: model.limit?.context ?? null,
        output: model.limit?.output ?? null
      },
      modalities: {
        input: model.modalities?.input ?? [],
        output: model.modalities?.output ?? []
      },
      tool_call: typeof model.tool_call === "boolean" ? model.tool_call : null,
      temperature: typeof model.temperature === "boolean" ? model.temperature : null,
      cost: trimCost(model.cost)
    };
    kept += 1;
  }

  out[providerId] = { models: trimmed };
}

// Sanity guard: never overwrite the existing artifact with an empty catalog.
if (kept === 0) {
  throw new Error("no models found in source — wrong input file?");
}

const json = JSON.stringify(out);
writeFileSync(OUT_PATH, json);
console.log(`kept ${kept} models across ${PROVIDERS.length} providers, ${(json.length / 1024).toFixed(0)} KB -> ${OUT_PATH}`);
