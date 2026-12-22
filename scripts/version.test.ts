import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { bumpWorkspaceVersion, nextVersion } from "./version";
import { assertVersionsAligned, rewriteCargoVersions } from "./workspace";

function readPackageVersion(manifestPath: string): string {
  const parsed = JSON.parse(readFileSync(manifestPath, "utf-8")) as { version: string };

  return parsed.version;
}

const tempDirs: string[] = [];

afterEach(() => {
  while (tempDirs.length > 0) {
    rmSync(tempDirs.pop()!, { recursive: true, force: true });
  }
});

function createFixtureWorkspace(overrides: {
  readonly rootVersion?: string;
  readonly coreVersion?: string;
  readonly reactVersion?: string;
  readonly cargoPackageVersion?: string;
  readonly drawboyDepLine?: string;
  readonly hostDepLine?: string;
  readonly readmeVersion?: string;
} = {}): string {
  const root = mkdtempSync(join(tmpdir(), "drawboy-version-test-"));
  tempDirs.push(root);

  mkdirSync(join(root, "packages/core"), { recursive: true });
  mkdirSync(join(root, "packages/react"), { recursive: true });
  mkdirSync(join(root, "packages/internal"), { recursive: true });
  mkdirSync(join(root, "crates/drawboy"), { recursive: true });
  mkdirSync(join(root, "crates/drawboy-host"), { recursive: true });
  mkdirSync(join(root, "crates/drawboy-evals"), { recursive: true });

  writeFileSync(
    join(root, "package.json"),
    `${JSON.stringify({
      name: "drawboy",
      version: overrides.rootVersion ?? "0.1.0",
      private: true
    }, null, 2)}\n`
  );
  writeFileSync(
    join(root, "packages/core/package.json"),
    `${JSON.stringify({ name: "@coldsmirk/drawboy-core", version: overrides.coreVersion ?? "0.1.0" }, null, 2)}\n`
  );
  writeFileSync(
    join(root, "packages/react/package.json"),
    `${JSON.stringify({
      name: "@coldsmirk/drawboy-react",
      version: overrides.reactVersion ?? "0.1.0",
      peerDependencies: { "@coldsmirk/drawboy-core": "workspace:^" }
    }, null, 2)}\n`
  );
  writeFileSync(
    join(root, "packages/internal/package.json"),
    `${JSON.stringify({
      name: "drawboy-internal",
      version: "0.0.0",
      private: true
    }, null, 2)}\n`
  );

  writeFileSync(
    join(root, "crates/drawboy/Cargo.toml"),
    "[package]\nname = \"drawboy\"\nversion.workspace = true\n"
  );
  writeFileSync(
    join(root, "crates/drawboy-host/Cargo.toml"),
    "[package]\nname = \"drawboy-host\"\nversion.workspace = true\n"
  );
  writeFileSync(
    join(root, "crates/drawboy-evals/Cargo.toml"),
    "[package]\nname = \"drawboy-evals\"\nversion.workspace = true\npublish = false\n"
  );

  const cargoToml = [
    "[workspace]",
    "members = [\"crates/*\"]",
    "",
    "[workspace.package]",
    "edition = \"2024\"",
    `version = "${overrides.cargoPackageVersion ?? "0.1.0"}"`,
    "license = \"MIT\"",
    "",
    "[workspace.dependencies]",
    overrides.drawboyDepLine ?? "drawboy = { version = \"0.1.0\", path = \"crates/drawboy\" }",
    overrides.hostDepLine ?? "drawboy-host = { version = \"0.1.0\", path = \"crates/drawboy-host\" }",
    "axum = \"0.8.9\"",
    "serde = { version = \"1\", features = [\"derive\"] }",
    ""
  ].join("\n");

  writeFileSync(join(root, "Cargo.toml"), cargoToml);

  const installed = overrides.readmeVersion ?? "0.1.0";

  writeFileSync(join(root, "README.md"), `drawboy = "${installed}"\ndrawboy-host = { version = "${installed}", features = ["in-memory"] }\ntokio = "1"\n`);
  writeFileSync(join(root, "crates/drawboy/README.md"), `drawboy = "${installed}"\n`);

  return root;
}

describe("nextVersion", () => {
  it.each([
    ["0.1.0", "patch", "0.1.1"],
    ["0.1.0", "minor", "0.2.0"],
    ["0.1.0", "major", "1.0.0"],
    ["0.1.0", "2.3.4", "2.3.4"]
  ])("computes %s + %s -> %s", (current, kind, expected) => {
    expect(nextVersion(current, kind)).toBe(expected);
  });

  it("refuses unknown bump kinds and prerelease increments", () => {
    expect(() => nextVersion("0.1.0", "banana")).toThrow(/Unknown bump/);
    expect(() => nextVersion("0.2.0-rc.1", "patch")).toThrow(/Refusing to bump/);
  });
});

describe("bumpWorkspaceVersion", () => {
  it("moves npm manifests, [workspace.package], and internal [workspace.dependencies] together", () => {
    const root = createFixtureWorkspace();
    const refreshLockfile = vi.fn();

    const result = bumpWorkspaceVersion(root, "minor", { refreshLockfile });

    expect(result).toEqual({
      current: "0.1.0",
      next: "0.2.0",
      packageManifestCount: 3,
      internalCrateCount: 2
    });
    expect(refreshLockfile).toHaveBeenCalledWith(root);

    expect(readPackageVersion(join(root, "package.json"))).toBe("0.2.0");
    expect(readPackageVersion(join(root, "packages/core/package.json"))).toBe("0.2.0");
    expect(readPackageVersion(join(root, "packages/react/package.json"))).toBe("0.2.0");
    // Private packages stay untouched.
    expect(readPackageVersion(join(root, "packages/internal/package.json"))).toBe("0.0.0");

    const updatedCargo = readFileSync(join(root, "Cargo.toml"), "utf-8");
    expect(updatedCargo).toContain("version = \"0.2.0\"");
    expect(updatedCargo).toContain("drawboy = { version = \"0.2.0\", path = \"crates/drawboy\" }");
    expect(updatedCargo).toContain("drawboy-host = { version = \"0.2.0\", path = \"crates/drawboy-host\" }");
    // External dependencies stay untouched.
    expect(updatedCargo).toContain("axum = \"0.8.9\"");
    expect(updatedCargo).toContain("serde = { version = \"1\", features = [\"derive\"] }");
    // The READMEs install what was released, and other crates as they did.
    expect(readFileSync(join(root, "README.md"), "utf-8"))
      .toBe("drawboy = \"0.2.0\"\ndrawboy-host = { version = \"0.2.0\", features = [\"in-memory\"] }\ntokio = \"1\"\n");
    expect(readFileSync(join(root, "crates/drawboy/README.md"), "utf-8")).toBe("drawboy = \"0.2.0\"\n");
    expect(() => assertVersionsAligned(root)).not.toThrow();
  });

  it("refuses and leaves every file untouched when any side disagrees", () => {
    const cases = [
      { label: "workspace.package disagrees", overrides: { cargoPackageVersion: "0.2.0" } },
      { label: "npm package disagrees", overrides: { reactVersion: "0.1.1" } },
      { label: "a README installs another version", overrides: { readmeVersion: "0.0.9" } },
      {
        label: "internal crate dependency disagrees",
        overrides: { hostDepLine: "drawboy-host = { version = \"0.1.1\", path = \"crates/drawboy-host\" }" }
      },
      {
        label: "internal crate dependency lacks version",
        overrides: { drawboyDepLine: "drawboy = { path = \"crates/drawboy\" }" }
      }
    ];

    for (const { overrides } of cases) {
      const root = createFixtureWorkspace(overrides);
      const beforeCargo = readFileSync(join(root, "Cargo.toml"), "utf-8");
      const beforeRootPkg = readFileSync(join(root, "package.json"), "utf-8");
      const refreshLockfile = vi.fn();

      expect(() => bumpWorkspaceVersion(root, "patch", { refreshLockfile })).toThrow(/Workspace versions disagree/);
      expect(refreshLockfile).not.toHaveBeenCalled();
      expect(readFileSync(join(root, "Cargo.toml"), "utf-8")).toBe(beforeCargo);
      expect(readFileSync(join(root, "package.json"), "utf-8")).toBe(beforeRootPkg);
    }
  });

  it("rewrites only internal path dependencies inside [workspace.dependencies]", () => {
    const original = [
      "[workspace.package]",
      "version = \"0.1.0\"",
      "",
      "[workspace.dependencies]",
      "drawboy = { version = \"0.1.0\", path = \"crates/drawboy\" }",
      "drawboy-host = { path = \"crates/drawboy-host\", version = \"0.1.0\" }",
      "rig = { package = \"rig-core\", version = \"0.44\", default-features = false }",
      "",
      "[profile.release]",
      "lto = true",
      ""
    ].join("\n");

    const rewritten = rewriteCargoVersions(original, "0.2.0");

    expect(rewritten).toContain("[workspace.package]\nversion = \"0.2.0\"");
    expect(rewritten).toContain("drawboy = { version = \"0.2.0\", path = \"crates/drawboy\" }");
    expect(rewritten).toContain("drawboy-host = { path = \"crates/drawboy-host\", version = \"0.2.0\" }");
    expect(rewritten).toContain("rig = { package = \"rig-core\", version = \"0.44\", default-features = false }");
  });
});
