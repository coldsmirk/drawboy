# Releasing

Releases are **tag-driven**. Pushing a `v*` tag runs the [`Release`](.github/workflows/release.yml) workflow, which verifies the tag matches every published package version **and** the Cargo workspace version, re-runs the gates (typecheck / lint:check / lint:css:check / test / build, then cargo fmt / clippy / test with Postgres), publishes the non-private packages to npm, and cuts a GitHub Release whose notes git-cliff generates from the Conventional Commit history since the previous tag (see [`cliff.toml`](cliff.toml)).

The Rust crates (`drawboy`, `drawboy-host`, `drawboy-axum`, `drawboy-postgres`) release with the npm packages under the same version and are **not** published to a registry: hosts depend on them through git, pinned to the release tag:

```toml
drawboy-host = { git = "https://github.com/coldsmirk/drawboy", tag = "v0.2.0" }
```

## One-time setup

1. **npm scope** — the packages publish under the `@coldsmirk` scope, shared with the other coldsmirk projects (canon, nodeloom, inkstone). The scope already exists; the first publish of each package simply creates it there.
2. **`NPM_TOKEN` secret** — create an npm **automation** (or granular, with _Read and write_ on `@coldsmirk/*`) access token, then add it to the GitHub repo: _Settings → Secrets and variables → Actions → New repository secret_ → name `NPM_TOKEN`, value the token. A token already scoped to `@coldsmirk/*` for canon/nodeloom/inkstone works as-is.

That is all the workflow needs — `GITHUB_TOKEN` is provided automatically.

> npm provenance is **not** used: provenance requires a public source repository and this repo is private. The workflow keeps `id-token: write`, so you can later switch to npm Trusted Publishing (OIDC, no stored token — works for private repos) or add `--provenance` back to the publish step if the repo becomes public.

Before a first release, rehearse the publish without burning a version (no token needed) — pack
each package and read what would ship:

```bash
for package in packages/*; do (cd "$package" && pnpm pack --pack-destination /tmp/drawboy-pack); done
tar tzf /tmp/drawboy-pack/*.tgz
```

It catches packaging / `files` mistakes that a real tag would otherwise publish for good (pnpm's
`publish --dry-run` only reports that it skipped the publish; it lists nothing). Check the packed
`package.json` too: `workspace:` ranges must have become versions.

## Cutting a release

### Before you tag

- Be on `main` with a **clean, up-to-date** working tree (the publish runs from the tagged commit).
- Confirm the commits since the last tag are **Conventional** — they drive the auto-generated notes, and the notes cannot be regenerated after the Release is cut.
- Preview those notes locally first: `git cliff --unreleased`. This needs [git-cliff](https://git-cliff.org) installed locally (`brew install git-cliff` or `cargo install git-cliff`) — only for this optional preview; the release itself runs git-cliff via `orhun/git-cliff-action`, so no local install is required.

### Bump, commit, tag, push

The non-private packages and the Cargo workspace share one version, bumped together:

```bash
pnpm version:patch      # or version:minor / version:major / an explicit x.y.z
```

This updates the root manifest, every package's `version`, and the Cargo workspace's `[workspace.package] version` (which every crate inherits) to one shared next version, refreshes `Cargo.lock` (`cargo update --workspace --offline`), and prints the exact `current -> next` it computed plus the commands below — **copy them from the script's output** rather than from this doc, so the version is always the freshly computed one:

```bash
git add package.json packages/*/package.json Cargo.toml Cargo.lock
git commit -m "chore(release): v<next>"
git tag -a v<next> -m "v<next>"
git push --follow-tags
```

The manifests are staged **by name**: `git commit -am` would sweep any unrelated tracked change sitting in the working tree into the release commit — the one commit that must contain nothing but the version bump.

The tag is **annotated** (`-a`) on purpose: `git push --follow-tags` pushes annotated tags but not lightweight ones.

A Husky **pre-push** hook runs `pnpm typecheck && pnpm test` locally before the push completes, so a broken tree never reaches GitHub — if either fails, the tag is not pushed and the release never starts.

Always bump with the script. The pushed tag **must** equal every published package version and the Cargo workspace version (the workflow verifies this and fails otherwise); the script refuses to bump when the two sides disagree, and hand-editing a manifest breaks that check.

## When a release fails

The job runs the gates and the tag-match check **before** publishing, so where it failed decides how to recover:

- **Before publish** (a gate or the tag-match check failed) — nothing was published. Fix the cause; if the tree is unchanged, just re-run the workflow from the **Actions** tab. If you need to change the commit, delete the bad tag locally and on the remote, then re-tag and re-push.
- **At or after publish** — the publish step is the **point of no return**. `pnpm -r publish` is not atomic and a published npm version **cannot be republished**, so if any package published you cannot reuse the tag: bump to a **new** version and re-release. The partially-published version is burned.

## After the workflow

Confirm the release landed: the Release run is green, the GitHub Release exists with sensible notes, and the new version resolves on npm:

```bash
npm view @coldsmirk/drawboy-core version
npm view @coldsmirk/drawboy-react version
```

## CI

Every push to `main` and every pull request targeting `main` runs the [`CI`](.github/workflows/ci.yml) workflow: a TypeScript job (`pnpm install --frozen-lockfile` → typecheck → lint:check → lint:css:check → test → build) and a Rust job (cargo fmt --check → clippy `-D warnings` → the whole test suite, the Postgres adapters included, against a service container). Both sides check the golden protocol fixtures: the Rust tests fail when a recording no longer matches, and the TypeScript tests replay the same files. Feature branches are covered by their PR run. These are the same gates the Release workflow re-runs after the tag-match check, so a green CI on `main` is a strong signal a release will clear its gates before tagging.
