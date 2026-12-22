// Bump the synced version across the root manifest, every publishable package, the Cargo
// workspace (`[workspace.package] version` and every internal crate's version in
// `[workspace.dependencies]`), and the versions the READMEs install, then print the git commands to
// cut the release. The package, crate and README sets are discovered from disk (not hardcoded) so
// they can never drift from the workspace,
// and writes are computed up front then flushed together so any mismatch aborts before a file is
// mutated. The pnpm lockfile does not change (workspace links are path-based); Cargo.lock records
// the workspace crates' versions, so it is refreshed with `cargo update --workspace --offline`.
// Run via jiti (already a dev dependency):
//   jiti scripts/version.ts <patch|minor|major|x.y.z>
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { assertVersionsAligned, isDirectExecution, repoRoot, rewriteCargoVersions, rewriteReadmeVersions } from "./workspace";

export interface BumpResult {
  readonly current: string;
  readonly next: string;
  readonly packageManifestCount: number;
  readonly internalCrateCount: number;
}

export interface BumpOptions {
  readonly refreshLockfile?: (root: string) => void;
}

const SEMVER = /^\d+\.\d+\.\d+$/;

export function nextVersion(version: string, kind: string): string {
  if (SEMVER.test(kind)) {
    return kind;
  }

  if (!SEMVER.test(version)) {
    throw new Error(`Refusing to bump non-x.y.z version "${version}" with "${kind}" — pass an explicit x.y.z instead.`);
  }

  const [major, minor, patch] = version.split(".");

  switch (kind) {
    case "major": {
      return `${Number(major) + 1}.0.0`;
    }

    case "minor": {
      return `${major}.${Number(minor) + 1}.0`;
    }

    case "patch": {
      return `${major}.${minor}.${Number(patch) + 1}`;
    }

    default: {
      throw new Error(`Unknown bump "${kind}" (use patch | minor | major | x.y.z)`);
    }
  }
}

function defaultRefreshLockfile(root: string): void {
  execFileSync("cargo", ["update", "--workspace", "--offline"], {
    cwd: root,
    stdio: "inherit"
  });
}

export function bumpWorkspaceVersion(
  root: string,
  bump: string,
  options: BumpOptions = {}
): BumpResult {
  const {
    version: current,
    npmPackages,
    cargo,
    readmes
  } = assertVersionsAligned(root);
  const next = nextVersion(current, bump);

  if (!SEMVER.test(next)) {
    throw new Error(`Refusing to write invalid version "${next}" (current "${current}") — pass an explicit x.y.z instead.`);
  }

  const manifestPaths = [join(root, "package.json"), ...npmPackages.map(pkg => pkg.manifestPath)];

  // Compute every rewrite first; only flush once all reads/replacements succeed, so a bad manifest
  // can never leave a half-bumped tree. Replace only the first (top-level) "version" field.
  const writes = manifestPaths.map(path => {
    return {
      path,
      // Replacer as a function: a plain-string replacement would interpret `$`-sequences in it.
      contents: readFileSync(path, "utf-8").replace(/"version":\s*"[^"]+"/, () => `"version": "${next}"`)
    };
  });

  writes.push({
    path: cargo.manifestPath,
    contents: rewriteCargoVersions(cargo.text, next)
  });

  const crates = new Set(cargo.publishableCrateNames);

  writes.push(...readmes.map(readme => {
    return {
      path: join(root, readme.path),
      contents: rewriteReadmeVersions(readme.text, crates, next)
    };
  }));

  for (const { path, contents } of writes) {
    writeFileSync(path, contents);
  }

  const refreshLockfile = options.refreshLockfile ?? defaultRefreshLockfile;
  refreshLockfile(root);

  return {
    current,
    next,
    packageManifestCount: manifestPaths.length,
    internalCrateCount: cargo.internalDependencies.length
  };
}

function main(): void {
  const bump = process.argv[2];

  if (bump === undefined || bump.length === 0) {
    throw new Error("Usage: jiti scripts/version.ts <patch|minor|major|x.y.z>");
  }

  const root = repoRoot(import.meta.url);
  const result = bumpWorkspaceVersion(root, bump);

  console.log(
    `Bumped ${result.current} -> ${result.next} across ${result.packageManifestCount} package manifests, the Cargo workspace (${result.internalCrateCount} internal crates) and the READMEs.`
  );
  console.log("Next:");
  // Stage the touched files by name — `commit -am` would sweep any unrelated tracked change
  // sitting in the working tree into the release commit.
  console.log("  git add package.json packages/*/package.json Cargo.toml Cargo.lock README.md crates/*/README.md");
  console.log(`  git commit -m "chore(release): v${result.next}"`);
  // Annotated tag (-a): `git push --follow-tags` pushes annotated tags but not lightweight ones.
  console.log(`  git tag -a v${result.next} -m "v${result.next}"`);
  console.log("  git push --follow-tags");
}

if (isDirectExecution(import.meta.url, process.argv[1])) {
  main();
}
