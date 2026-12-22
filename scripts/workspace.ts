/**
 * Shared workspace discovery (manifests and the READMEs that install the crates),
 * version-alignment checks, and topological ordering for the release and version-bump scripts
 * (`scripts/version.ts`, `scripts/release.ts`).
 */
import { execFileSync } from "node:child_process";
import { globSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export interface WorkspaceNpmPackage {
  readonly name: string;
  readonly version: string;
  readonly directory: string;
  readonly manifestPath: string;
  readonly repositoryUrl?: string;
  readonly repositoryDirectory?: string;
  readonly dependencies: Readonly<Record<string, string>>;
  readonly peerDependencies: Readonly<Record<string, string>>;
}

export interface InternalCrateDependency {
  readonly name: string;
  readonly path: string;
  readonly version?: string;
}

export interface CargoWorkspaceVersions {
  readonly manifestPath: string;
  readonly text: string;
  readonly workspaceVersion?: string;
  readonly internalDependencies: readonly InternalCrateDependency[];
  readonly publishableCrateNames: readonly string[];
}

export interface Readme {
  readonly path: string;
  readonly text: string;
  /**
   * The workspace crates its Cargo snippets install, each at the version it names.
   */
  readonly installs: ReadonlyArray<{ readonly crate: string; readonly version: string }>;
}

export interface CargoMetadataPackage {
  readonly name: string;
  readonly version: string;
  readonly manifestPath: string;
  readonly publish: readonly string[] | null;
  readonly internalDependencies: readonly string[];
}

interface RawPackageJson {
  name?: string;
  version?: string;
  private?: boolean;
  repository?: string | { url?: string; directory?: string };
  dependencies?: Record<string, string>;
  peerDependencies?: Record<string, string>;
}

interface RawCargoMetadata {
  packages: Array<{
    id: string;
    name: string;
    version: string;
    manifest_path: string;
    publish: string[] | null;
    dependencies: Array<{
      name: string;
      kind: string | null;
      path: string | null;
    }>;
  }>;
  workspace_members: string[];
}

/**
 * Matches the `[workspace.package]` section's `version = "..."` entry.
 */
export const WORKSPACE_PACKAGE_VERSION = /(?<prefix>\[workspace\.package\][^[]*?\nversion\s*=\s*)"(?<version>[^"]+)"/;

const WORKSPACE_DEPENDENCIES_SECTION = /(?<header>\[workspace\.dependencies\])(?<body>(?:(?!\n\[)[\s\S])*)/;
const INLINE_TABLE_DEPENDENCY = /^(?<name>[\w-]+)\s*=\s*\{(?<fields>[^\n}]*)\}/gm;
const PATH_FIELD = /\bpath\s*=\s*"(?<path>[^"]+)"/;
const VERSION_FIELD = /\bversion\s*=\s*"(?<version>[^"]+)"/;
const CRATE_NAME = /^\[package\][^[]*?\nname\s*=\s*"(?<name>[^"]+)"/m;
const CRATE_PUBLISH_FALSE = /^\[package\][^[]*?\npublish\s*=\s*false\b/m;
// A Cargo dependency line of a README: `name = "x.y.z"`, or `name = { version = "x.y.z", … }`.
const INSTALL_LINE = /^(?<head>(?<name>[\w-]+)\s*=\s*(?:\{[^\n}]*?\bversion\s*=\s*)?)"(?<version>[^"]+)"/gm;

export function repoRoot(metaUrl: string): string {
  return join(dirname(fileURLToPath(metaUrl)), "..");
}

export function isDirectExecution(metaUrl: string, argv1: string | undefined): boolean {
  return argv1 !== undefined && resolve(fileURLToPath(metaUrl)) === resolve(argv1);
}

export function readRootVersion(root: string): string {
  const raw = JSON.parse(readFileSync(join(root, "package.json"), "utf-8")) as RawPackageJson;

  if (typeof raw.version !== "string" || raw.version.length === 0) {
    throw new Error("Root package.json is missing a version.");
  }

  return raw.version;
}

export function readNpmPackages(root: string): WorkspaceNpmPackage[] {
  return globSync("packages/*/package.json", { cwd: root })
    .toSorted()
    .flatMap(rel => {
      const manifestPath = join(root, rel);
      const raw = JSON.parse(readFileSync(manifestPath, "utf-8")) as RawPackageJson;

      if (raw.private === true) {
        return [];
      }

      if (typeof raw.name !== "string" || typeof raw.version !== "string") {
        throw new TypeError(`${rel} is missing name or version.`);
      }

      const repositoryUrl = typeof raw.repository === "string" ? raw.repository : raw.repository?.url;
      const repositoryDirectory = typeof raw.repository === "string" ? undefined : raw.repository?.directory;

      return [
        {
          name: raw.name,
          version: raw.version,
          directory: relative(root, dirname(manifestPath)).replaceAll("\\", "/"),
          manifestPath,
          repositoryUrl,
          repositoryDirectory,
          dependencies: raw.dependencies ?? {},
          peerDependencies: raw.peerDependencies ?? {}
        }
      ];
    });
}

export function parseCargoWorkspace(cargoText: string): {
  readonly workspaceVersion?: string;
  readonly internalDependencies: readonly InternalCrateDependency[];
} {
  const workspaceVersion = WORKSPACE_PACKAGE_VERSION.exec(cargoText)?.groups?.version;
  const depsSection = WORKSPACE_DEPENDENCIES_SECTION.exec(cargoText)?.groups?.body ?? "";
  const internalDependencies: InternalCrateDependency[] = [];

  for (const match of depsSection.matchAll(INLINE_TABLE_DEPENDENCY)) {
    const name = match.groups?.name;
    const fields = match.groups?.fields;

    if (name === undefined || fields === undefined) {
      continue;
    }

    const path = PATH_FIELD.exec(fields)?.groups?.path;

    if (path === undefined) {
      continue;
    }

    const version = VERSION_FIELD.exec(fields)?.groups?.version;

    internalDependencies.push({
      name,
      path,
      version
    });
  }

  return {
    workspaceVersion,
    internalDependencies
  };
}

export function readCargoWorkspace(root: string): CargoWorkspaceVersions {
  const manifestPath = join(root, "Cargo.toml");
  const text = readFileSync(manifestPath, "utf-8");
  const parsed = parseCargoWorkspace(text);
  const publishableCrateNames = globSync("crates/*/Cargo.toml", { cwd: root })
    .toSorted()
    .flatMap(rel => {
      const crateText = readFileSync(join(root, rel), "utf-8");

      if (CRATE_PUBLISH_FALSE.test(crateText)) {
        return [];
      }

      const name = CRATE_NAME.exec(crateText)?.groups?.name;

      if (name === undefined) {
        throw new Error(`${rel} is missing [package] name.`);
      }

      return [name];
    });

  return {
    manifestPath,
    text,
    workspaceVersion: parsed.workspaceVersion,
    internalDependencies: parsed.internalDependencies,
    publishableCrateNames
  };
}

/**
 * The READMEs that install a crate of the workspace, by name: the root's and each crate's.
 */
export function readReadmes(root: string, crates: ReadonlySet<string>): Readme[] {
  return globSync(["README.md", "crates/*/README.md"], { cwd: root })
    .toSorted()
    .flatMap(path => {
      const text = readFileSync(join(root, path), "utf-8");
      const installs = text.matchAll(INSTALL_LINE)
        .map(match => match.groups as { name: string; version: string })
        .filter(({ name }) => crates.has(name))
        .map(({ name, version }) => {
          return { crate: name, version };
        })
        .toArray();

      return installs.length === 0
        ? []
        : [
            {
              path: path.replaceAll("\\", "/"),
              text,
              installs
            }
          ];
    });
}

/**
 * Replaces the version in every line of a README that installs a crate of the workspace.
 */
export function rewriteReadmeVersions(text: string, crates: ReadonlySet<string>, next: string): string {
  return text.replaceAll(INSTALL_LINE, (line, ...match: unknown[]) => {
    const { head, name } = match.at(-1) as { head: string; name: string };

    return crates.has(name) ? `${head}"${next}"` : line;
  });
}

/**
 * Verifies that root `package.json`, every publishable npm package, `[workspace.package] version`,
 * every internal crate dependency in `[workspace.dependencies]`, and every version a README
 * installs carry one shared version.
 */
export function assertVersionsAligned(root: string): {
  readonly version: string;
  readonly npmPackages: readonly WorkspaceNpmPackage[];
  readonly cargo: CargoWorkspaceVersions;
  readonly readmes: readonly Readme[];
} {
  const version = readRootVersion(root);
  const npmPackages = readNpmPackages(root);
  const cargo = readCargoWorkspace(root);
  const readmes = readReadmes(root, new Set(cargo.publishableCrateNames));
  const problems: string[] = [];

  for (const pkg of npmPackages) {
    if (pkg.version !== version) {
      problems.push(`${pkg.directory}/package.json (${pkg.name}) is at "${pkg.version}", expected "${version}"`);
    }
  }

  if (cargo.workspaceVersion !== version) {
    problems.push(`Cargo.toml [workspace.package] is at "${cargo.workspaceVersion ?? "?"}", expected "${version}"`);
  }

  const internalByName = new Map(cargo.internalDependencies.map(dep => [dep.name, dep]));

  for (const dep of cargo.internalDependencies) {
    if (dep.version === undefined) {
      problems.push(`Cargo.toml [workspace.dependencies] "${dep.name}" has path "${dep.path}" but no version`);
    } else if (dep.version !== version) {
      problems.push(`Cargo.toml [workspace.dependencies] "${dep.name}" is at "${dep.version}", expected "${version}"`);
    }
  }

  for (const crateName of cargo.publishableCrateNames) {
    if (!internalByName.has(crateName)) {
      problems.push(`Cargo.toml [workspace.dependencies] is missing internal crate "${crateName}"`);
    }
  }

  for (const { path, installs } of readmes) {
    problems.push(...installs
      .filter(install => install.version !== version)
      .map(install => `${path} installs "${install.crate}" at "${install.version}", expected "${version}"`));
  }

  if (problems.length > 0) {
    throw new Error(`Workspace versions disagree — align them first:\n- ${problems.join("\n- ")}`);
  }

  return {
    version,
    npmPackages,
    cargo,
    readmes
  };
}

/**
 * Replaces `[workspace.package] version` and every internal dependency's `version` inside
 * `[workspace.dependencies]` in `Cargo.toml`, leaving external dependencies untouched.
 */
export function rewriteCargoVersions(cargoText: string, next: string): string {
  const withWorkspaceVersion = cargoText.replace(WORKSPACE_PACKAGE_VERSION, (...match: unknown[]) => {
    const { prefix } = match.at(-1) as { prefix: string };

    return `${prefix}"${next}"`;
  });

  return withWorkspaceVersion.replace(WORKSPACE_DEPENDENCIES_SECTION, (...sectionMatch: unknown[]) => {
    const { header, body } = sectionMatch.at(-1) as { header: string; body: string };
    const rewrittenBody = body.replaceAll(INLINE_TABLE_DEPENDENCY, (line, ...depMatch: unknown[]) => {
      const { fields } = depMatch.at(-1) as { fields: string };

      if (!PATH_FIELD.test(fields)) {
        return line;
      }

      return line.replace(VERSION_FIELD, () => `version = "${next}"`);
    });

    return `${header}${rewrittenBody}`;
  });
}

function registerDependencies(
  name: string,
  deps: readonly string[],
  knownNames: ReadonlySet<string>,
  inDegree: Map<string, number>,
  dependents: Map<string, string[]>
): void {
  const seen = new Set<string>();

  for (const dep of deps) {
    if (dep === name || !knownNames.has(dep) || seen.has(dep)) {
      continue;
    }

    seen.add(dep);
    inDegree.set(name, (inDegree.get(name) ?? 0) + 1);
    dependents.get(dep)?.push(name);
  }
}

/**
 * Orders `items` so that every dependency appears before the items that depend on it, breaking
 * ties alphabetically by name for deterministic output.
 */
export function topologicalOrder<Item>(
  items: readonly Item[],
  nameOf: (item: Item) => string,
  dependenciesOf: (item: Item) => readonly string[]
): Item[] {
  const byName = new Map(items.map(item => [nameOf(item), item]));
  const knownNames = new Set(byName.keys());
  const inDegree = new Map<string, number>();
  const dependents = new Map<string, string[]>();

  for (const item of items) {
    const name = nameOf(item);
    inDegree.set(name, 0);
    dependents.set(name, []);
  }

  for (const item of items) {
    registerDependencies(nameOf(item), dependenciesOf(item), knownNames, inDegree, dependents);
  }

  const ready: string[] = [];

  for (const [name, degree] of inDegree) {
    if (degree === 0) {
      ready.push(name);
    }
  }

  ready.sort();
  const ordered: Item[] = [];

  while (ready.length > 0) {
    const current = ready.shift()!;
    ordered.push(byName.get(current)!);
    const nextNames = dependents.get(current) ?? [];

    for (const next of nextNames) {
      const remaining = (inDegree.get(next) ?? 1) - 1;
      inDegree.set(next, remaining);

      if (remaining === 0) {
        ready.push(next);
        ready.sort();
      }
    }
  }

  if (ordered.length !== items.length) {
    throw new Error("Dependency cycle detected in workspace publish order.");
  }

  return ordered;
}

export function isPublishableCrate(pkg: Pick<CargoMetadataPackage, "publish">): boolean {
  return pkg.publish === null || pkg.publish.includes("crates-io");
}

export function readCargoMetadata(root: string): CargoMetadataPackage[] {
  const stdout = execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
    cwd: root,
    encoding: "utf-8"
  });
  const parsed = JSON.parse(stdout) as RawCargoMetadata;
  const members = new Set(parsed.workspace_members);

  return parsed.packages
    .filter(pkg => members.has(pkg.id))
    .map(pkg => {
      return {
        name: pkg.name,
        version: pkg.version,
        manifestPath: pkg.manifest_path,
        publish: pkg.publish,
        internalDependencies: pkg.dependencies
          .filter(dep => dep.path !== null && (dep.kind === null || dep.kind === "build"))
          .map(dep => dep.name)
      };
    });
}
