// Release verification and rerun-safe publishing for both registries (npm and crates.io) plus the
// GitHub Release. Called from `.github/workflows/release.yml` and `.github/workflows/ci.yml`:
//   jiti scripts/release.ts verify-tag <vX.Y.Z>
//   jiti scripts/release.ts verify-npm-packs
//   jiti scripts/release.ts publish-npm [--dry-run]
//   jiti scripts/release.ts publish-crates [--dry-run]
//   jiti scripts/release.ts ensure-github-release <vX.Y.Z> <notes-file>
import type { CargoMetadataPackage } from "./workspace";

import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";

import {
  assertVersionsAligned,
  isDirectExecution,
  isPublishableCrate,
  readCargoMetadata,
  readNpmPackages,
  repoRoot,
  topologicalOrder
} from "./workspace";

export type CommandRunner = (command: string, args: readonly string[], cwd: string) => void;
export type RegistryFetcher = (url: string, init?: { readonly headers?: Record<string, string> }) => Promise<{ readonly status: number }>;

export interface PublishOutcome {
  readonly name: string;
  readonly version: string;
  readonly action: "published" | "skipped";
}

export interface PackedNpmPackage {
  readonly name: string;
  readonly version: string;
  readonly directory: string;
  readonly files: readonly string[];
  readonly repositoryUrl: string;
  readonly repositoryDirectory: string;
}

const EXPECTED_REPOSITORY_URL = "git+https://github.com/coldsmirk/drawboy.git";
const CRATES_IO_USER_AGENT = "drawboy-release (https://github.com/coldsmirk/drawboy)";

function defaultRunCommand(command: string, args: readonly string[], cwd: string): void {
  execFileSync(command, [...args], {
    cwd,
    stdio: "inherit"
  });
}

async function defaultFetch(
  url: string,
  init?: { readonly headers?: Record<string, string> }
): Promise<{ readonly status: number }> {
  const response = await fetch(url, init);

  return { status: response.status };
}

function assertLicensesMatchRoot(root: string, directories: readonly string[]): void {
  const rootLicense = readFileSync(join(root, "LICENSE"), "utf-8");
  const problems: string[] = [];

  for (const directory of directories) {
    const licensePath = join(root, directory, "LICENSE");

    try {
      const copy = readFileSync(licensePath, "utf-8");

      if (copy !== rootLicense) {
        problems.push(`${directory}/LICENSE differs from root LICENSE`);
      }
    } catch {
      problems.push(`${directory}/LICENSE is missing`);
    }
  }

  if (problems.length > 0) {
    throw new Error(`Package license check failed:\n- ${problems.join("\n- ")}`);
  }
}

/**
 * Verifies that `tag` (`v<x.y.z>`) matches every publishable npm package, `[workspace.package]`,
 * every internal crate dependency in `[workspace.dependencies]`, every version a README installs,
 * every publishable Cargo crate's metadata version, and every publishable artifact's `LICENSE`
 * file.
 */
export function verifyTag(
  root: string,
  tag: string,
  options: { readonly readMetadata?: (cwd: string) => readonly CargoMetadataPackage[] } = {}
): string {
  if (!tag.startsWith("v") || tag.length < 2) {
    throw new Error(`Tag "${tag}" must start with "v" (e.g. v0.1.0).`);
  }

  const expectedVersion = tag.slice(1);
  const { version, npmPackages } = assertVersionsAligned(root);

  if (version !== expectedVersion) {
    throw new Error(`Workspace version "${version}" does not match tag "${tag}".`);
  }

  const metadata = (options.readMetadata ?? readCargoMetadata)(root);
  const publishableCrates = metadata.filter(pkg => isPublishableCrate(pkg));

  for (const crate of publishableCrates) {
    if (crate.version !== expectedVersion) {
      throw new Error(`Crate "${crate.name}" is at "${crate.version}", expected "${expectedVersion}" for tag "${tag}".`);
    }
  }

  const crateDirs = publishableCrates.map(crate => relative(root, dirname(crate.manifestPath)).replaceAll("\\", "/"));
  assertLicensesMatchRoot(root, [...npmPackages.map(pkg => pkg.directory), ...crateDirs]);

  return expectedVersion;
}

function collectExportTargets(
  value: unknown,
  targets: Set<string>,
  problems: string[],
  prefix: string
): void {
  if (typeof value === "string") {
    targets.add(value.replace(/^\.\//, "package/"));

    return;
  }

  if (value === null || typeof value !== "object") {
    return;
  }

  for (const [key, nested] of Object.entries(value)) {
    if (key === "source") {
      problems.push(`exports${prefix} still exposes dev condition "source"`);

      continue;
    }

    collectExportTargets(nested, targets, problems, `${prefix}.${key}`);
  }
}

function readTarEntry(tarballPath: string, entryPath: string): string {
  return execFileSync("tar", ["-xzOf", tarballPath, entryPath], { encoding: "utf-8" });
}

/**
 * Packs each publishable npm package with `pnpm pack` and verifies its tarball contents and
 * rewritten `package.json`: no leftover `workspace:` ranges, `repository.url` + `directory`
 * preserved for provenance verification, every declared export file present (with no dev `source`
 * condition left behind), and both `README.md` and `LICENSE` included.
 */
export function verifyNpmPacks(root: string): PackedNpmPackage[] {
  const packages = readNpmPackages(root);
  const rootLicense = readFileSync(join(root, "LICENSE"), "utf-8");
  const results: PackedNpmPackage[] = [];
  const tempRoot = mkdtempSync(join(tmpdir(), "drawboy-npm-pack-"));

  try {
    for (const pkg of packages) {
      const packDir = mkdtempSync(join(tempRoot, "pkg-"));
      execFileSync("pnpm", ["pack", "--pack-destination", packDir], {
        cwd: join(root, pkg.directory),
        stdio: "pipe"
      });

      const tarballs = readdirSync(packDir).filter(file => file.endsWith(".tgz"));

      if (tarballs.length !== 1) {
        throw new Error(`Expected one tarball from pnpm pack in ${pkg.directory}, found ${tarballs.length}.`);
      }

      const tarballPath = join(packDir, tarballs[0]!);
      const files = execFileSync("tar", ["-tzf", tarballPath], { encoding: "utf-8" })
        .trim()
        .split("\n")
        .filter(Boolean)
        .toSorted();

      const packedManifest = JSON.parse(readTarEntry(tarballPath, "package/package.json")) as {
        readonly name?: string;
        readonly version?: string;
        readonly repository?: { readonly url?: string; readonly directory?: string };
        readonly exports?: Record<string, unknown>;
        readonly dependencies?: Record<string, string>;
        readonly peerDependencies?: Record<string, string>;
        readonly optionalDependencies?: Record<string, string>;
      };

      const problems: string[] = [];

      if (packedManifest.name !== pkg.name || packedManifest.version !== pkg.version) {
        problems.push(`manifest identity ${packedManifest.name}@${packedManifest.version} differs from ${pkg.name}@${pkg.version}`);
      }

      for (const sectionName of ["dependencies", "peerDependencies", "optionalDependencies"] as const) {
        const section = packedManifest[sectionName] ?? {};

        for (const [depName, range] of Object.entries(section)) {
          if (range.startsWith("workspace:")) {
            problems.push(`${sectionName}.${depName} still carries "${range}"`);
          }
        }
      }

      if (packedManifest.repository?.url !== EXPECTED_REPOSITORY_URL) {
        problems.push(`repository.url is "${packedManifest.repository?.url ?? ""}", expected "${EXPECTED_REPOSITORY_URL}"`);
      }

      if (packedManifest.repository?.directory !== pkg.directory) {
        problems.push(`repository.directory is "${packedManifest.repository?.directory ?? ""}", expected "${pkg.directory}"`);
      }

      if (!files.includes("package/README.md")) {
        problems.push("package/README.md is missing from tarball");
      }

      if (!files.includes("package/LICENSE")) {
        problems.push("package/LICENSE is missing from tarball");
      } else if (readTarEntry(tarballPath, "package/LICENSE") !== rootLicense) {
        problems.push("package/LICENSE differs from root LICENSE");
      }

      const exportTargets = new Set<string>();
      collectExportTargets(packedManifest.exports, exportTargets, problems, "");

      if (exportTargets.size === 0) {
        problems.push("packed package.json declares no exports");
      }

      for (const target of exportTargets) {
        if (!files.includes(target)) {
          problems.push(`exported file "${target}" is missing from tarball`);
        }
      }

      if (problems.length > 0) {
        throw new Error(`Packed npm archive check failed for ${pkg.name}:\n- ${problems.join("\n- ")}`);
      }

      results.push({
        name: pkg.name,
        version: pkg.version,
        directory: pkg.directory,
        files,
        repositoryUrl: packedManifest.repository!.url!,
        repositoryDirectory: packedManifest.repository!.directory!
      });
    }
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }

  return results;
}

export async function isPublishedOnNpm(
  name: string,
  version: string,
  fetcher: RegistryFetcher = defaultFetch
): Promise<boolean> {
  const url = `https://registry.npmjs.org/${encodeURIComponent(name)}/${encodeURIComponent(version)}`;
  const { status } = await fetcher(url, { headers: { accept: "application/json" } });

  if (status === 200) {
    return true;
  }

  if (status === 404) {
    return false;
  }

  throw new Error(`npm registry returned HTTP ${status} while checking ${name}@${version}.`);
}

export async function isPublishedOnCratesIo(
  name: string,
  version: string,
  fetcher: RegistryFetcher = defaultFetch
): Promise<boolean> {
  const url = `https://crates.io/api/v1/crates/${encodeURIComponent(name)}/${encodeURIComponent(version)}`;
  const { status } = await fetcher(url, {
    headers: {
      accept: "application/json",
      "user-agent": CRATES_IO_USER_AGENT
    }
  });

  if (status === 200) {
    return true;
  }

  if (status === 404) {
    return false;
  }

  throw new Error(`crates.io returned HTTP ${status} while checking ${name}@${version}.`);
}

/**
 * Publishes every non-private npm package in topological order with provenance, skipping any
 * package version already present on npm so a partial release can be recovered by re-running.
 */
export async function publishNpm(
  root: string,
  options: {
    readonly dryRun?: boolean;
    readonly fetcher?: RegistryFetcher;
    readonly runCommand?: CommandRunner;
    readonly log?: (line: string) => void;
  } = {}
): Promise<PublishOutcome[]> {
  const packages = readNpmPackages(root);
  const ordered = topologicalOrder(
    packages,
    pkg => pkg.name,
    pkg => [...Object.keys(pkg.dependencies), ...Object.keys(pkg.peerDependencies)]
  );
  const fetcher = options.fetcher ?? defaultFetch;
  const runCommand = options.runCommand ?? defaultRunCommand;
  const log = options.log ?? (line => console.log(line));
  const outcomes: PublishOutcome[] = [];

  for (const pkg of ordered) {
    const alreadyPublished = await isPublishedOnNpm(pkg.name, pkg.version, fetcher);

    if (alreadyPublished) {
      log(`skip (already published on npm): ${pkg.name}@${pkg.version}`);
      outcomes.push({
        name: pkg.name,
        version: pkg.version,
        action: "skipped"
      });

      continue;
    }

    log(`publish (npm${options.dryRun === true ? ", dry-run" : ""}): ${pkg.name}@${pkg.version}`);
    const args = ["--filter", pkg.name, "publish", "--access", "public", "--no-git-checks", "--provenance"];

    if (options.dryRun === true) {
      args.push("--dry-run");
    }

    runCommand("pnpm", args, root);
    outcomes.push({
      name: pkg.name,
      version: pkg.version,
      action: "published"
    });
  }

  return outcomes;
}

/**
 * Publishes every publishable workspace crate to crates.io in topological dependency order,
 * skipping any crate version already present on crates.io so a partial release can be recovered by
 * re-running. Remaining crates are passed together to `cargo publish --locked -p ...` so Cargo
 * verifies and publishes them in dependency order with built-in sparse-index polling.
 */
export async function publishCrates(
  root: string,
  options: {
    readonly dryRun?: boolean;
    readonly readMetadata?: (cwd: string) => readonly CargoMetadataPackage[];
    readonly fetcher?: RegistryFetcher;
    readonly runCommand?: CommandRunner;
    readonly log?: (line: string) => void;
  } = {}
): Promise<PublishOutcome[]> {
  const metadata = (options.readMetadata ?? readCargoMetadata)(root);
  const publishable = metadata.filter(pkg => isPublishableCrate(pkg));
  const ordered = topologicalOrder(
    publishable,
    crate => crate.name,
    crate => crate.internalDependencies
  );
  const fetcher = options.fetcher ?? defaultFetch;
  const runCommand = options.runCommand ?? defaultRunCommand;
  const log = options.log ?? (line => console.log(line));
  const outcomes: PublishOutcome[] = [];
  const pending: CargoMetadataPackage[] = [];

  for (const crate of ordered) {
    const alreadyPublished = await isPublishedOnCratesIo(crate.name, crate.version, fetcher);

    if (alreadyPublished) {
      log(`skip (already published on crates.io): ${crate.name}@${crate.version}`);
      outcomes.push({
        name: crate.name,
        version: crate.version,
        action: "skipped"
      });
    } else {
      pending.push(crate);
    }
  }

  if (pending.length === 0) {
    return outcomes;
  }

  const args = ["publish", "--locked"];

  if (options.dryRun === true) {
    args.push("--dry-run");
  }

  for (const crate of pending) {
    log(`publish (crates.io${options.dryRun === true ? ", dry-run" : ""}): ${crate.name}@${crate.version}`);
    args.push("-p", crate.name);
  }

  runCommand("cargo", args, root);

  for (const crate of pending) {
    outcomes.push({
      name: crate.name,
      version: crate.version,
      action: "published"
    });
  }

  return outcomes;
}

/**
 * Creates the GitHub Release for `tag` unless one already exists, keeping workflow reruns clean.
 */
export function ensureGitHubRelease(
  root: string,
  tag: string,
  notesFile: string,
  options: {
    readonly releaseExists?: (releaseTag: string, cwd: string) => boolean;
    readonly runCommand?: CommandRunner;
    readonly log?: (line: string) => void;
  } = {}
): "created" | "skipped" {
  const log = options.log ?? (line => console.log(line));
  const exists = (options.releaseExists ?? defaultGitHubReleaseExists)(tag, root);

  if (exists) {
    log(`skip (already exists): GitHub Release ${tag}`);

    return "skipped";
  }

  log(`create: GitHub Release ${tag}`);
  const runCommand = options.runCommand ?? defaultRunCommand;
  runCommand("gh", ["release", "create", tag, "--title", tag, "--notes-file", notesFile], root);

  return "created";
}

function defaultGitHubReleaseExists(tag: string, cwd: string): boolean {
  const probe = spawnSync("gh", ["release", "view", tag], {
    cwd,
    encoding: "utf-8"
  });

  if (probe.status === 0) {
    return true;
  }

  const output = `${probe.stdout}${probe.stderr}`.toLowerCase();

  if (output.includes("release not found")) {
    return false;
  }

  throw new Error(`gh release view ${tag} failed (exit ${probe.status ?? "null"}): ${output.trim()}`);
}

async function main(): Promise<void> {
  const [command, ...rest] = process.argv.slice(2);
  const root = repoRoot(import.meta.url);

  switch (command) {
    case "verify-tag": {
      const tag = rest[0];

      if (tag === undefined || tag.length === 0) {
        throw new Error("Usage: jiti scripts/release.ts verify-tag <vX.Y.Z>");
      }

      const version = verifyTag(root, tag);
      console.log(`Verified tag ${tag} matches all npm packages, Cargo crates, internal dependencies, README installs, and LICENSE files (v${version}).`);

      return;
    }

    case "verify-npm-packs": {
      const packed = verifyNpmPacks(root);

      for (const pkg of packed) {
        console.log(`${pkg.name}@${pkg.version} (${pkg.directory}) — ${pkg.files.length} files:`);

        for (const file of pkg.files) {
          console.log(`  ${file}`);
        }
      }

      return;
    }

    case "publish-npm": {
      await publishNpm(root, { dryRun: rest.includes("--dry-run") });

      return;
    }

    case "publish-crates": {
      await publishCrates(root, { dryRun: rest.includes("--dry-run") });

      return;
    }

    case "ensure-github-release": {
      const [tag, notesFile] = rest;

      if (tag === undefined || notesFile === undefined) {
        throw new Error("Usage: jiti scripts/release.ts ensure-github-release <vX.Y.Z> <notes-file>");
      }

      ensureGitHubRelease(root, tag, notesFile);

      return;
    }

    default: {
      throw new Error(
        `Unknown subcommand "${command ?? ""}". Use verify-tag | verify-npm-packs | publish-npm | publish-crates | ensure-github-release.`
      );
    }
  }
}

if (isDirectExecution(import.meta.url, process.argv[1])) {
  await main();
}
