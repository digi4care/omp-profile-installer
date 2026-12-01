# Standalone profile package specification

This document defines the authoring contract for a standalone profile package accepted by `omp-profile`. It is the normative target for new standalone profile repositories. The installer repository, [`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer), bundles no profile catalog; from a checkout, its example package at `omp-profile-example/profile/` is a valid local source. Select a source explicitly when listing or installing.

## Repository layout

A standalone profile repository keeps its package files at the repository
root — the layout `github:OWNER/REPO` source resolution reads — alongside
its human-facing documentation:

```text
<repository-root>/
├── README.md                 # human-facing profile overview
├── docs/                     # optional profile-specific design records
├── config.yml
├── CHANGELOG.md
└── agent/
```

The repository root is both where the profile's README and design records
live and the installer source root passed to `omp-profile` with `--source`
(use `.` from the root, or `github:OWNER/REPO`). Only `agent/` is installed.

The authoring kit in the installer repository keeps its demo package under
`omp-profile-example/profile/` purely as a fixture convenience, so one
checkout can hold both the kit documentation and a complete example package.
When creating a standalone repository, copy the *contents* of that
`profile/` directory to the new repository's root; do not carry the nested
`profile/` level over.

`config.yml` at the repository root must parse and set `installable: true`
for the package to be discoverable. It must declare:

- `name`: the lowercase kebab-case package slug used with `--profile`; it is not required to match the repository directory name.
- `version`: the package's current semantic version.
- `description`: a concise human-readable package description.

Keep the human-facing README at repository-root `README.md` and optional design records in repository-root `docs/`; neither is part of the installed payload. Keep exactly one `CHANGELOG.md` in the source root beside `config.yml`. The example package source is `omp-profile-example/profile/`, with its sole example manifest at `omp-profile-example/profile/config.yml`.

The repository-root README must explain the profile's purpose, intended users and tasks, installed behavior and additional instructions, prerequisites, limitations, and non-goals. State clearly which files or rules the profile adds and avoid claiming capabilities that are not included in its payload. It must also link to the [`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer) repository so readers can find the `omp-profile` CLI and its installation instructions.

### GitHub repository metadata and discoverability

The profile website still needs to be built. Once available, it will use
the GitHub topic `omp-profile` to discover repositories. Before a
standalone profile repository is considered ready for publication, set two
pieces of GitHub repository metadata — these live on the repository itself,
not in the package payload:

- **Description:** a concise, accurate summary of the profile, consistent
  with the `description` in the package `config.yml`.
- **Topics:** add the `omp-profile` topic so the website's topic search can
  find and list the repository. Also add `omp-profiles` where possible;
  using both topics is the preferred outcome.

Neither the Description nor the topics affect the package's structural
validity: a package remains valid without them, but a repository missing
them is not discoverable by the website and is not publication-ready. These
are GitHub repository settings, not tags in `config.yml` — do not record
them in the manifest.

Whoever completes or publishes a profile repository — human or agent —
sets this metadata when they have the access and tooling to do so. An agent
must not claim the repository is complete while this metadata is unset: if
the repository does not exist, the agent lacks access, or no suitable tool
is available, it reports the exact outstanding metadata action (the
Description and both topics) to the user instead of silently omitting it.
Never edit metadata on an unrelated repository.

## Installed payload and file handling

The repository-root `agent/` directory is the only package content copied by the installer. Its nested files and directories are copied recursively. Keep the repository-root README and design records outside `agent/`; keep the package's single `CHANGELOG.md` beside `config.yml` at the repository root and outside `agent/`.

The two `config.yml` files in a package are distinct: the repository-root `config.yml` is the package manifest (`name`, `version`, `description`, `installable`) read by the installer and never installed, while `agent/config.yml` is an OMP configuration overlay that is installed into the target profile.

`agent/config.yml` is not copied verbatim. The installer handles it according to the selected config mode. In default candidate mode, the behavior depends on whether the command is an initial install or an update, and on the state of the active config:

- **Initial install (no active config):** the package config becomes the active `config.yml`.
- **Update, installer-created and unedited config:** the active config is refreshed in place from the new package config.
- **Update, pre-existing or user-edited config:** the active config is preserved — its `extensions:` list excepted — and the package config is published as `config.yml.new` for manual reconciliation. The resolved extension entries are registered directly in the active config (see [Extension paths](#extension-paths-in-agentconfigyml)); every other package config key flows through the candidate.
- **Update, config deleted by the user:** the config stays absent; the installer does not recreate it.

The explicit modes override this:
- `--config-merge` requests a structural merge into the profile config.
- `--config-replace` requests full replacement and can overwrite unrelated profile settings; the installer backs up the existing config first.

The installer rejects symlinks and unsafe relative paths anywhere under `agent/`. Use ordinary files and directories with safe relative paths in the payload.

### Extension paths in `agent/config.yml`

Entries under `extensions:` in `agent/config.yml` may be absolute paths or
paths relative to the package's `agent/` directory. A relative entry lets a
package ship its own extensions inside the payload without hardcoding the
install location:

```yaml
extensions:
  - ./extensions/hello-world.ts  # relative to the package agent/ directory
  - /opt/shared/my-extension.ts  # absolute paths are kept unchanged
```

Before any mutation, the installer validates every relative entry: it must
stay inside `agent/` (no `..` traversal), name an existing regular file, and
not be a symlink. Any violation fails the install before anything is
written. A valid relative entry resolves to the absolute path of the copied
file under the selected target agent directory, so the installed config
points at the file the install actually placed. Absolute entries are never
rewritten.

Every extension entrypoint a package intends to activate must be declared
under `extensions:`. An undeclared extension file is still copied with the
payload, but the package registers nothing for it: activation, update
reconciliation, and `omp-profile remove` bookkeeping all cover only declared
entries. A package must not rely on ambient discovery of extension files
for activation or ownership; an entrypoint that should be active is
declared, and an entrypoint that is declared resolves to a shipped file.

This declaration contract has two directions, and the installer validates
both — the second within a defined scope. Declared entries must name
existing files. In the reverse direction, the installer preflights the
payload's canonical extension directory, `agent/extensions/`, for the
entrypoints OMP itself discovers and loads (OMP v19.4.0): top-level
`*.ts`/`*.js` files, one-level subdirectory `index.ts`/`index.js` files,
and subdirectory `package.json` `omp.extensions` (or legacy
`pi.extensions`) entries. This preflight runs before any mutation on
install, dry-run, and update; an entrypoint found there that no
`extensions:` entry declares fails the command with a diagnostic naming
the undeclared file, before anything is written.

The preflight covers exactly the OMP-discoverable entrypoints and no
more. Helper files are not treated as entrypoints: a `.ts` file nested
below the discovery depth, or a subdirectory with neither a matching
`index.ts`/`index.js` nor a manifest entry, is ordinary payload and is
never flagged. Extension modules outside `agent/extensions/` — elsewhere
in `agent/` or at absolute external paths — cannot be inferred
automatically: the installer cannot know which of those files a package
intends to activate, so nothing checks them against `extensions:`. For
that scope the cross-check remains manual: authors must compare the
payload's extension files against `extensions:` when assembling or
reviewing a package, and reviewers should repeat the check rather than
trust the config to be complete. A JSON/YAML schema validates one
document, not sibling files, so the schema covers neither direction.

Resolution happens against the selected target profile only —
installing into one named profile never changes the global config or any
other named profile's config. Registration is profile-scoped the same way:
resolved entries are registered only in the selected profile's active
config, and `omp-profile remove` withdraws exactly the entries the
ownership manifest records for that install — never a user entry, even an
identical one.

How resolved extension paths reach the active config depends on the
selected config mode:

- **Merge mode (`--config-merge`)** is idempotent: existing config entries
  are preserved, and already-registered resolved extension paths are not
  duplicated on repeated installs or updates.
- **Candidate mode** treats the active config's `extensions:` list as the
  one exception to its never-edit-a-user-owned-config rule. The installer
  registers the package's resolved extension entries directly in the
  selected profile's active config — even when that config is pre-existing
  or user-edited — so the extension is active immediately after install or
  update; merging `config.yml.new` is never required to activate it. Every
  other key in the package config keeps the existing candidate contract:
  the active config's remaining content is preserved and the package
  config is published as `config.yml.new` for manual reconciliation.
  Registration appends the resolved entries the active config does not
  already list; on update it also withdraws exactly the entries a previous
  run registered that the package no longer declares. User-added entries
  are never touched, including one identical to a package path this
  install never registered. If the user deleted the active config, it
  stays absent and there is nothing to register into; the recorded
  ownership is kept so a later run reconciles a recreated config.
- **Dry runs** report the extension file to be copied, its resolved absolute
  path, and the named profile it would register in, without mutating the
  active config. They run the same pre-mutation checks as a real install,
  including the `agent/extensions/` entrypoint preflight, so an omitted
  canonical entrypoint fails a dry run exactly as it fails an install.
  When candidate mode would edit a pre-existing active
  config's `extensions:` list, the dry run also reports that active-config
  edit: the target profile, the entries it would add and withdraw as a
  minimal diff, and the backup taken before writing.

#### Schema modeline for `agent/config.yml`

When a package ships `agent/config.yml`, reference the kit-owned JSON
Schema with a YAML Language Server modeline as the file's first line:

```yaml
# yaml-language-server: $schema=./profile-config.schema.json
```

Keep the schema file at `agent/profile-config.schema.json` inside the
payload so the relative reference resolves both in the source repository
and in the installed profile — only `agent/` is installed. Use the
modeline, not a top-level `$schema` YAML key.

The schema is a narrow editor aid for the `extensions:` field, not a
complete OMP `config.yml` schema: OMP v19.4.0 defines no official schema
for `config.yml` (its only JSON schema is MCP-specific), so the kit schema
deliberately permits the other OMP settings it does not describe. It
validates the config document alone — it cannot check that declared
extension paths exist, nor that shipped extension files are declared; the
cross-check above and the installer's pre-mutation validation cover those.

As a kit authoring convention, the schema requires `extensions:` to be an
array whenever `agent/config.yml` exists; write `extensions: []` when a
profile ships no extensions. This convention is the kit's own, not an OMP
requirement.

Profile-specific design and decision documents belong in the profile repository's root `docs/`. They are tracked source documentation, not installer payload: only `agent/` is installed. Do not treat local-only archives as the profile documentation source.

## Versioning

Each package is independently versioned with SemVer in the repository-root `config.yml`. Bump the package version for every change to its payload or metadata, including shipped documentation. Keep exactly one `CHANGELOG.md` beside `config.yml`, with a dated entry for each version describing the actual changes. Versions are independent of `omp-profile` CLI releases.

Use major for breaking changes to the package's user-facing contract, minor for additive backward-compatible behavior, and patch for fixes or clarifications that leave that contract intact. The CLI's `--version` option is an exact assertion against the selected source manifest; it does not resolve tags. The CLI refuses updates to an older package version.

After publishing a higher package version to the recorded source, `status --install-id <id>` reports that the source has moved on. `update --install-id <id>` reapplies an existing install from its recorded source pin and is a no-op when already current; it never creates a new install. See the installer's [update guide](../../docs/installer-guide.md) for the full lifecycle.

## Validation and source selection

Always select the standalone package source explicitly when listing or previewing installation. Run these commands from the profile repository root, whose root is the installer source root:

```sh
PROFILE_SLUG=your-profile-slug
PROFILE_TMP=$(mktemp -d)
trap 'rm -rf "$PROFILE_TMP"' EXIT
omp-profile list --source .
omp-profile install --profile "$PROFILE_SLUG" --source . \
  --dry-run --agent-dir "$PROFILE_TMP/agent"
```

The install command above is a validation preview only: `--dry-run` changes
no profile state. It does create a temporary target directory, which the
`trap` above removes when the shell exits — the directory is not discarded
automatically without that cleanup. It is not an installation command; do not
turn it into one by removing `--dry-run`, since a real install must target a
persistent profile rather than a temporary directory. Confirm that `list`
shows the expected name, version, and description, and inspect the dry-run
plan and its file set before installing. The `/agent` basename in the example
ensures the default install ID derived from the agent directory meets the
installer's lowercase identifier rules. Use the repository's documented validation workflow for any additional package checks.
Profile repositories are not Rust crates. Their push validation should check the package contract with the installer CLI; Rust tests, Clippy, and formatting gates apply to changes in the installer repository, not profile payloads.

The v0.4.0 CLI rejects the old `topology.yml` manifest name and
`topologies/<directory>/` catalog layout, with migration guidance rather than
silently misreading either layout. Catalog maintainers must rename each
package manifest from `topology.yml` to `config.yml` — every
`topologies/<name>/topology.yml` becomes `profiles/<name>/config.yml` — and
rename the catalog directory from `topologies/` to `profiles/`. Standalone
packages must rename their repository-root `topology.yml` to `config.yml`.
New and maintained standalone profiles should use the source-root layout
specified here.


