/**
 * What a host takes on with each entry of the React package. The main entry, its math and its fences need
 * no component library: their imports lead to no `@mantine/…` and to nothing under `mantine/`, and the kit
 * imports from what stays, never the other way round. The main entry brings no Markdown parser either, as
 * the package is built: a chunk it shares with another entry would. The lint is sealed, so this is a test
 * and no rule. It stands here, where Node's types are: the package's sources see none.
 */
import { globSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

import { build } from "tsdown";
import ts from "typescript";
import { beforeAll, describe, expect, it } from "vitest";

import { repoRoot } from "./workspace";

const packageRoot = join(repoRoot(import.meta.url), "packages/react");
const source = join(packageRoot, "src");

function nameOf(file: string): string {
  return relative(source, file).replaceAll("\\", "/");
}

// Every specifier the file imports or hands on, its types' included.
function importsOf(file: string): string[] {
  return ts.preProcessFile(readFileSync(file, "utf-8"), true, true).importedFiles.map(imported => imported.fileName);
}

// The source file a relative specifier names.
function fileOf(from: string, specifier: string): string {
  const base = resolve(dirname(from), specifier);
  const found = ["", ".ts", ".tsx", "/index.ts"].map(suffix => `${base}${suffix}`).find(path => ts.sys.fileExists(path));

  if (found === undefined) {
    throw new Error(`${nameOf(from)} imports ${specifier}, which names no source file`);
  }

  return found;
}

// Each import of the kit, or of Mantine, met on the walk from the named sources.
function kitReachedFrom(names: string[]): string[] {
  const unread = names.map(name => join(source, name));
  const met = new Set(unread);
  const reached: string[] = [];

  for (let file = unread.pop(); file !== undefined; file = unread.pop()) {
    for (const specifier of importsOf(file)) {
      const target = specifier.startsWith(".") ? fileOf(file, specifier) : null;

      if (specifier.startsWith("@mantine/") || (target !== null && nameOf(target).startsWith("mantine/"))) {
        reached.push(`${nameOf(file)} imports ${specifier}`);
      } else if (target !== null && !met.has(target)) {
        met.add(target);
        unread.push(target);
      }
    }
  }

  return reached.toSorted();
}

// What each file of the package as it is built imports, by its name there. It leaves what was built before.
async function builtImports(): Promise<Map<string, readonly string[]>> {
  const { bundles } = await build({
    clean: false,
    copy: [],
    cwd: packageRoot,
    dts: false,
    logLevel: "silent",
    write: false
  });

  return new Map(bundles.flatMap(({ chunks }) => chunks.filter(chunk => chunk.type === "chunk").map(({ fileName, imports }) => [fileName, imports])));
}

describe("the entries of @coldsmirk/drawboy-react", () => {
  it("leads from the main entry, math and fences to no component library", () => {
    expect(kitReachedFrom(["index.ts", "math.ts", "fences.ts"])).toEqual([]);
  });

  it("has nothing outside mantine/ import from it, or from Mantine", () => {
    const staying = globSync("**/*.{ts,tsx}", { cwd: source, exclude: ["mantine/**"] });

    expect(kitReachedFrom(staying)).toEqual([]);
  });

  it("sees an import of Mantine where there is one", () => {
    expect(kitReachedFrom(["mantine/actions.tsx"])).toContain("mantine/actions.tsx imports @mantine/core");
  });
});

describe("a built entry of @coldsmirk/drawboy-react", () => {
  let imports: Map<string, readonly string[]>;

  // A build takes as long as the machine lets it.
  beforeAll(async () => {
    imports = await builtImports();
  }, 60_000);

  // The packages an entry brings, through every file of the package it is split into.
  function broughtBy(file: string, met = new Set<string>()): string[] {
    const own = imports.get(file);

    if (own === undefined) {
      return [file];
    }

    if (met.has(file)) {
      return [];
    }

    met.add(file);

    return [...new Set(own.flatMap(imported => broughtBy(imported, met)))].toSorted();
  }

  it.each([
    { entry: "index.js", brings: ["@coldsmirk/drawboy-core", "react", "react/jsx-runtime"] },
    { entry: "fences.js", brings: ["marked", "remark-gfm", "remark-parse", "unified"] },
    { entry: "math.js", brings: ["remark-math"] }
  ])("brings what it needs and no more: $entry", ({ entry, brings }) => {
    expect(imports.has(entry)).toBe(true);
    expect(broughtBy(entry)).toEqual(brings);
  });
});
