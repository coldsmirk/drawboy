import type { CargoMetadataPackage } from "./workspace";

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ensureGitHubRelease,
  publishCrates,
  publishNpm,
  verifyTag
} from "./release";
import { topologicalOrder } from "./workspace";

const tempDirs: string[] = [];

afterEach(() => {
  while (tempDirs.length > 0) {
    rmSync(tempDirs.pop()!, { recursive: true, force: true });
  }
});

function createReleaseWorkspace(version = "0.1.0"): {
  readonly root: string;
  readonly metadata: readonly CargoMetadataPackage[];
} {
  const root = mkdtempSync(join(tmpdir(), "drawboy-release-test-"));
  tempDirs.push(root);

  const license = "MIT License\n\nCopyright (c) 2026 Venus\n";
  writeFileSync(join(root, "LICENSE"), license);

  for (const dir of [
    "packages/core",
    "packages/react",
    "crates/drawboy",
    "crates/drawboy-host",
    "crates/drawboy-axum",
    "crates/drawboy-postgres",
    "evals"
  ]) {
    mkdirSync(join(root, dir), { recursive: true });
  }

  for (const dir of [
    "packages/core",
    "packages/react",
    "crates/drawboy",
    "crates/drawboy-host",
    "crates/drawboy-axum",
    "crates/drawboy-postgres"
  ]) {
    writeFileSync(join(root, dir, "LICENSE"), license);
  }

  writeFileSync(
    join(root, "package.json"),
    `${JSON.stringify({
      name: "drawboy",
      version,
      private: true
    }, null, 2)}\n`
  );
  writeFileSync(
    join(root, "packages/core/package.json"),
    `${JSON.stringify({
      name: "@coldsmirk/drawboy-core",
      version,
      repository: {
        type: "git",
        url: "git+https://github.com/coldsmirk/drawboy.git",
        directory: "packages/core"
      }
    }, null, 2)}\n`
  );
  writeFileSync(
    join(root, "packages/react/package.json"),
    `${JSON.stringify({
      name: "@coldsmirk/drawboy-react",
      version,
      peerDependencies: { "@coldsmirk/drawboy-core": "workspace:^" },
      repository: {
        type: "git",
        url: "git+https://github.com/coldsmirk/drawboy.git",
        directory: "packages/react"
      }
    }, null, 2)}\n`
  );

  for (const crate of ["drawboy", "drawboy-host", "drawboy-axum", "drawboy-postgres"]) {
    writeFileSync(
      join(root, "crates", crate, "Cargo.toml"),
      `[package]\nname = "${crate}"\nversion.workspace = true\n`
    );
  }

  writeFileSync(
    join(root, "Cargo.toml"),
    [
      "[workspace]",
      "members = [\"crates/*\", \"evals\"]",
      "",
      "[workspace.package]",
      `version = "${version}"`,
      "",
      "[workspace.dependencies]",
      `drawboy = { version = "${version}", path = "crates/drawboy" }`,
      `drawboy-host = { version = "${version}", path = "crates/drawboy-host" }`,
      `drawboy-axum = { version = "${version}", path = "crates/drawboy-axum" }`,
      `drawboy-postgres = { version = "${version}", path = "crates/drawboy-postgres" }`,
      ""
    ].join("\n")
  );

  const metadata: CargoMetadataPackage[] = [
    {
      name: "drawboy-postgres",
      version,
      manifestPath: join(root, "crates/drawboy-postgres/Cargo.toml"),
      publish: null,
      internalDependencies: ["drawboy", "drawboy-host"]
    },
    {
      name: "drawboy-axum",
      version,
      manifestPath: join(root, "crates/drawboy-axum/Cargo.toml"),
      publish: null,
      internalDependencies: ["drawboy", "drawboy-host"]
    },
    {
      name: "drawboy-host",
      version,
      manifestPath: join(root, "crates/drawboy-host/Cargo.toml"),
      publish: null,
      internalDependencies: ["drawboy"]
    },
    {
      name: "drawboy",
      version,
      manifestPath: join(root, "crates/drawboy/Cargo.toml"),
      publish: null,
      internalDependencies: []
    },
    {
      name: "drawboy-evals",
      version,
      manifestPath: join(root, "evals/Cargo.toml"),
      publish: [],
      internalDependencies: ["drawboy"]
    }
  ];

  return { root, metadata };
}

describe("topologicalOrder", () => {
  it("orders dependencies before dependents deterministically and rejects cycles", () => {
    const items = [
      { name: "c", deps: ["a", "b"] },
      { name: "b", deps: ["a"] },
      { name: "a", deps: [] }
    ];

    expect(topologicalOrder(items, item => item.name, item => item.deps).map(item => item.name)).toEqual(["a", "b", "c"]);
    expect(() => topologicalOrder(
      [{ name: "a", deps: ["b"] }, { name: "b", deps: ["a"] }],
      item => item.name,
      item => item.deps
    )).toThrow(/cycle/i);
  });
});

describe("verifyTag", () => {
  it("passes when tag, npm manifests, Cargo workspace, crates, and LICENSE copies agree", () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");

    expect(verifyTag(root, "v0.1.0", { readMetadata: () => metadata })).toBe("0.1.0");
  });

  it("refuses a mismatched tag or drifted LICENSE copy", () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");

    expect(() => verifyTag(root, "v0.2.0", { readMetadata: () => metadata })).toThrow(/does not match tag/);
    expect(() => verifyTag(root, "0.1.0", { readMetadata: () => metadata })).toThrow(/must start with "v"/);

    writeFileSync(join(root, "crates/drawboy/LICENSE"), "MIT License (modified)\n");
    expect(() => verifyTag(root, "v0.1.0", { readMetadata: () => metadata })).toThrow(/LICENSE differs/);
  });

  it("refuses a README that installs another version", () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");

    writeFileSync(join(root, "crates/drawboy-axum/README.md"), "drawboy-axum = \"0.0.9\"\n");

    expect(() => verifyTag(root, "v0.1.0", { readMetadata: () => metadata }))
      .toThrow("crates/drawboy-axum/README.md installs \"drawboy-axum\" at \"0.0.9\", expected \"0.1.0\"");
  });
});

describe("publishNpm", () => {
  it("publishes all packages in dependency order with --provenance on a fresh release", async () => {
    const { root } = createReleaseWorkspace("0.1.0");
    const commands: Array<{ command: string; args: readonly string[] }> = [];
    const logs: string[] = [];

    const outcomes = await publishNpm(root, {
      fetcher: () => Promise.resolve({ status: 404 }),
      runCommand: (command, args) => {
        commands.push({ command, args });
      },
      log: line => {
        logs.push(line);
      }
    });

    expect(outcomes).toEqual([
      {
        name: "@coldsmirk/drawboy-core",
        version: "0.1.0",
        action: "published"
      },
      {
        name: "@coldsmirk/drawboy-react",
        version: "0.1.0",
        action: "published"
      }
    ]);
    expect(commands).toEqual([
      {
        command: "pnpm",
        args: ["--filter", "@coldsmirk/drawboy-core", "publish", "--access", "public", "--no-git-checks", "--provenance"]
      },
      {
        command: "pnpm",
        args: ["--filter", "@coldsmirk/drawboy-react", "publish", "--access", "public", "--no-git-checks", "--provenance"]
      }
    ]);
    expect(logs).toEqual([
      "publish (npm): @coldsmirk/drawboy-core@0.1.0",
      "publish (npm): @coldsmirk/drawboy-react@0.1.0"
    ]);
  });

  it("skips already-published packages on rerun and publishes only what is missing", async () => {
    const { root } = createReleaseWorkspace("0.1.0");
    const commands: Array<{ command: string; args: readonly string[] }> = [];
    const logs: string[] = [];

    const outcomes = await publishNpm(root, {
      fetcher: url => Promise.resolve({
        status: url.includes("drawboy-core") ? 200 : 404
      }),
      runCommand: (command, args) => {
        commands.push({ command, args });
      },
      log: line => {
        logs.push(line);
      }
    });

    expect(outcomes).toEqual([
      {
        name: "@coldsmirk/drawboy-core",
        version: "0.1.0",
        action: "skipped"
      },
      {
        name: "@coldsmirk/drawboy-react",
        version: "0.1.0",
        action: "published"
      }
    ]);
    expect(commands).toHaveLength(1);
    expect(commands[0]?.args).toContain("@coldsmirk/drawboy-react");
    expect(logs[0]).toContain("skip (already published on npm): @coldsmirk/drawboy-core@0.1.0");
  });

  it("fails fast on unexpected registry HTTP errors instead of guessing", async () => {
    const { root } = createReleaseWorkspace("0.1.0");
    const runCommand = vi.fn();

    await expect(
      publishNpm(root, {
        fetcher: () => Promise.resolve({ status: 503 }),
        runCommand
      })
    ).rejects.toThrow(/HTTP 503/);
    expect(runCommand).not.toHaveBeenCalled();
  });
});

describe("publishCrates", () => {
  it("publishes all four publishable crates in dependency order and excludes publish = false crates", async () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");
    const commands: Array<{ command: string; args: readonly string[] }> = [];
    const seenUserAgents: string[] = [];

    const outcomes = await publishCrates(root, {
      readMetadata: () => metadata,
      fetcher: (_url, init) => {
        if (init?.headers?.["user-agent"] !== undefined) {
          seenUserAgents.push(init.headers["user-agent"]);
        }

        return Promise.resolve({ status: 404 });
      },
      runCommand: (command, args) => {
        commands.push({ command, args });
      },
      log: () => undefined
    });

    expect(outcomes.map(item => [item.name, item.action])).toEqual([
      ["drawboy", "published"],
      ["drawboy-host", "published"],
      ["drawboy-axum", "published"],
      ["drawboy-postgres", "published"]
    ]);
    expect(commands).toEqual([
      {
        command: "cargo",
        args: [
          "publish",
          "--locked",
          "-p",
          "drawboy",
          "-p",
          "drawboy-host",
          "-p",
          "drawboy-axum",
          "-p",
          "drawboy-postgres"
        ]
      }
    ]);
    expect(seenUserAgents).toHaveLength(4);
    expect(seenUserAgents.every(agent => agent.includes("drawboy-release"))).toBe(true);
  });

  it("skips crates already on crates.io and publishes only the remaining crates on rerun", async () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");
    const commands: Array<{ command: string; args: readonly string[] }> = [];
    const logs: string[] = [];
    const alreadyOnCratesIo = new Set(["drawboy", "drawboy-host"]);

    const outcomes = await publishCrates(root, {
      readMetadata: () => metadata,
      fetcher: url => {
        const [, afterCrates = ""] = url.split("/crates/", 2);
        const [name = ""] = afterCrates.split("/", 2);

        return Promise.resolve({ status: alreadyOnCratesIo.has(name) ? 200 : 404 });
      },
      runCommand: (command, args) => {
        commands.push({ command, args });
      },
      log: line => {
        logs.push(line);
      }
    });

    expect(outcomes.map(item => [item.name, item.action])).toEqual([
      ["drawboy", "skipped"],
      ["drawboy-host", "skipped"],
      ["drawboy-axum", "published"],
      ["drawboy-postgres", "published"]
    ]);
    expect(commands).toEqual([
      {
        command: "cargo",
        args: ["publish", "--locked", "-p", "drawboy-axum", "-p", "drawboy-postgres"]
      }
    ]);
    expect(logs).toEqual([
      "skip (already published on crates.io): drawboy@0.1.0",
      "skip (already published on crates.io): drawboy-host@0.1.0",
      "publish (crates.io): drawboy-axum@0.1.0",
      "publish (crates.io): drawboy-postgres@0.1.0"
    ]);
  });

  it("invokes no cargo publish when every crate version is already published", async () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");
    const runCommand = vi.fn();

    const outcomes = await publishCrates(root, {
      readMetadata: () => metadata,
      fetcher: () => Promise.resolve({ status: 200 }),
      runCommand,
      log: () => undefined
    });

    expect(outcomes.every(item => item.action === "skipped")).toBe(true);
    expect(runCommand).not.toHaveBeenCalled();
  });

  it("fails fast on unexpected crates.io HTTP errors", async () => {
    const { root, metadata } = createReleaseWorkspace("0.1.0");
    const runCommand = vi.fn();

    await expect(
      publishCrates(root, {
        readMetadata: () => metadata,
        fetcher: () => Promise.resolve({ status: 502 }),
        runCommand,
        log: () => undefined
      })
    ).rejects.toThrow(/HTTP 502/);
    expect(runCommand).not.toHaveBeenCalled();
  });
});

describe("ensureGitHubRelease", () => {
  it("creates the release when missing and skips it when already present", () => {
    const runCommand = vi.fn();

    expect(
      ensureGitHubRelease("/tmp/repo", "v0.1.0", "/tmp/notes.md", {
        releaseExists: () => false,
        runCommand,
        log: () => undefined
      })
    ).toBe("created");
    expect(runCommand).toHaveBeenCalledWith(
      "gh",
      ["release", "create", "v0.1.0", "--title", "v0.1.0", "--notes-file", "/tmp/notes.md"],
      "/tmp/repo"
    );

    runCommand.mockClear();
    expect(
      ensureGitHubRelease("/tmp/repo", "v0.1.0", "/tmp/notes.md", {
        releaseExists: () => true,
        runCommand,
        log: () => undefined
      })
    ).toBe("skipped");
    expect(runCommand).not.toHaveBeenCalled();
  });
});
