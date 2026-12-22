/**
 * The React package's main entry and its math need no component library: their imports lead to no
 * `@mantine/…` and to nothing under `mantine/`, and the kit imports from what stays, never the other
 * way round. The lint is sealed, so this is a test and no rule. It stands here, where Node's types
 * are: the package's sources see none.
 */
import { globSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

import ts from "typescript";
import { describe, expect, it } from "vitest";

import { repoRoot } from "./workspace";

const source = join(repoRoot(import.meta.url), "packages/react/src");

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

describe("the entries of @coldsmirk/drawboy-react", () => {
  it("leads from the main entry and math to no component library", () => {
    expect(kitReachedFrom(["index.ts", "math.ts"])).toEqual([]);
  });

  it("has nothing outside mantine/ import from it, or from Mantine", () => {
    const staying = globSync("**/*.{ts,tsx}", { cwd: source, exclude: ["mantine/**"] });

    expect(kitReachedFrom(staying)).toEqual([]);
  });

  it("sees an import of Mantine where there is one", () => {
    expect(kitReachedFrom(["mantine/actions.tsx"])).toContain("mantine/actions.tsx imports @mantine/core");
  });
});
