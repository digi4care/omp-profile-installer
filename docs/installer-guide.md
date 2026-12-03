# Installer guide: how `omp-profile` works

This guide explains the moving parts behind `omp-profile install` and the
commands around it, so the behavior — including its fail-closed checks —
is predictable before you run it.

## The five things an install touches

- **Profile package** — a versioned, self-contained package in a source. A
  standalone profile repository has `config.yml` and `agent/` at its root; a
  catalog uses `profiles/<slug>/` with the same manifest and payload. The
  installer repository bundles no catalog; from a checkout, its example
  package at `omp-profile-example/profile/` is a valid local source. Select
  the source explicitly because the CLI does not choose one implicitly.
- **OMP target profile** — a named OMP configuration (e.g.
  `digital-product-studio`), selected with `--target-profile`. OMP itself
  selects a profile; `omp --profile <name>` starts OMP with that profile.
- **Agent directory** — the on-disk directory OMP resolves for the profile
  (via `omp --profile <name> config path`), where the overlay's files and
  `config.yml` land.
- **Install ID** — a short lowercase name (`[a-z0-9][a-z0-9-]{0,63}`)
  selected with `--install-id`, under which the installer records one
  install: target, profile package, source, and ownership manifest. It is an
  **internal installer identifier only**. Passing `--install-id` does
  **not** create an executable, a wrapper, or any other command — nothing
  new appears on your `PATH`.
- **Alias wrapper** — an executable file on your `PATH` (e.g.
  `~/.local/bin/teddy`) that starts OMP with the selected target profile.
  OMP creates it, not the installer: when `install` is given both
  `--target-profile` and `--alias`, the package install commits first and
  the installer then delegates to `omp --profile <profile> --alias
  <alias>`, which creates the wrapper/symlink. The installer captures OMP's
  output and never creates the wrapper itself. At install time the
  requested alias name must not collide with an executable already on
  `PATH` (see [Alias name preflight](#alias-name-preflight)).

The default install ID is the target profile name (lowercased), or the
lowercased basename of the agent directory when there is no target profile.
Pass `--install-id` explicitly to choose a different name.

## Commands at a glance

| Command | What it does |
|---|---|
| `list` | Shows every installable profile package in the explicitly selected source, with `--json` for machine output. Changes nothing. |
| `install` | Plans, then applies a profile package into a target in one transaction and registers the install under its install ID; with `--target-profile P --alias C`, also delegates alias-wrapper creation to `omp --profile P --alias C` after the install lands. |
| `status --install-id <name>` | Read-only: what the registry records, manifest health, and whether the source has moved on. |
| `update --install-id <name>` | Re-applies an *existing* install's recorded install against the current source pin: refreshes verified manifest-managed files, preserves local edits and deletions, removes obsolete managed files, and refuses downgrades; a no-op when already current. Never creates an install. |
| `remove --install-id <name>` | Restores prior config values and deletes what the package added under that install ID. Files you edited since install are preserved and reported. |

Every command except `completions` accepts `--json` (exactly one JSON
document on stdout). Runtime failures print `error: <message>` on stderr and
exit 1; usage errors — unknown flags, missing required arguments, or
conflicting flags — are reported by the argument parser on stderr with exit
code 2.

**Dry run.** `install`, `remove`, `update`, and `self-update` accept
`--dry-run`: the plan is printed and no package, registry, or persistent
source-cache writes happen. A dry run reports a requested
`--target-profile P --alias C` delegation in its plan but never invokes
`omp --profile P --alias C`, so no alias wrapper is created or modified.
One caveat: resolving a named profile invokes
`omp --profile <name> config path`, which can create a missing profile
directory as an OMP side effect (the CLI removes it again only if empty,
best-effort). Everything else — including the preflight below — runs the same
checks as a real install, evaluated against the state at the time the
command runs; a later real run re-checks against whatever state it finds
then.

## Alias wrappers (`--alias`)

`install --target-profile P --alias C` installs the package as usual and
then, in a second step, asks OMP to create the alias wrapper:

```sh
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --target-profile example --alias example
# package install commits, then the installer runs:
#   omp --profile example --alias example
# and captures OMP's output.
```

- `--alias` requires a named `--target-profile` and may not be combined with
  `--agent-dir` (OMP creates the wrapper against a profile).
- The delegation runs only after the package install has committed. If OMP
  fails to create the wrapper, the installer reports an explicit
  partial-completion error that names the manual recovery command
  `omp --profile <profile> --alias <alias>`; the package install stays
  registered rather than being rolled back unsafely. Run the recovery
  command to finish the wrapper.
- `update` and `remove` never create or delete alias wrappers. Wrappers
  belong to the OMP target profile, not to an install's lifecycle; removing
  an install leaves any wrapper it once created in place.

## Source, ref, and version selection

- `--source` selects the profile package source: `github:OWNER/REPO`, an
  HTTPS GitHub URL, or a local path. It is required for `list` and `install`;
  this repository has no bundled catalog or default source. The source can be
  a standalone package root containing `config.yml` and `agent/`, or a
  catalog containing `profiles/<slug>/config.yml`. The declared manifest
  name selects the package with `--profile <slug>`. For example:

  ```sh
  # The example package bundled in this repository (from a checkout):
  omp-profile list --source ./omp-profile-example/profile
  omp-profile install --profile omp-profile-example \
    --source ./omp-profile-example/profile \
    --target-profile example

  # A standalone profile repository with config.yml and agent/ at its
  # root:
  omp-profile list --source github:OWNER/REPO
  ```

  Catalog sources remain supported when explicitly selected. `update`
  uses the source recorded for the existing install unless `--source` overrides
  it; an installed binary has no checkout from which to infer a source.

- `--ref` picks *which Git ref of the source tree* is read — a branch, tag,
  or commit. It only selects the checkout; it never implies a package
  version.
- `--version` on `install`/`update` is an **exact SemVer assertion** against
  the selected source's `config.yml` `version`: the command fails unless
  the source declares exactly that version. It is not a tag resolver.
- `update` refuses to move an install to an older package version, so a
  stale `--ref` or source cannot silently roll you back.

## The authoring skill (`--authoring-skill`)

`install --authoring-skill` installs exactly one thing: the
`omp-profiles` skill from the canonical installer repository. It is a
separate install mode, not a profile-package install:

```sh
# Into the current Git repository:
omp-profile install --authoring-skill --scope project

# Into your home directory (available to OMP and compatible tools):
omp-profile install --authoring-skill --scope global
```

- **Payload.** The skill's files (`SKILL.md`, `VERSION`, and its
  `references/*.md`) are read from the canonical installer repository at the
  remote default HEAD, resolved once and pinned to a commit; the skill
  version comes from the payload's `VERSION` file in that snapshot, and the
  install records a hidden `.omp-profile-installer.json` manifest with the
  version and per-file hashes. There is no `--source`
  to point elsewhere: this mode installs only this skill, never a
  profile package and never arbitrary skills. `--authoring-skill` therefore
  does not take `--source` or `--profile`, and combining it with the
  profile-package selectors is a usage error.
- **`--scope project`** installs under `.agents/skills/omp-profiles/`
  at the root of the current Git repository. The root is the nearest ancestor
  containing a `.git` entry — both a `.git` directory and a worktree `.git`
  file count. Outside a Git repository the command fails instead of guessing
  a location.
- **`--scope global`** installs under `$HOME/.agents/skills/omp-profiles/`.
- **`--dry-run`** prints the plan and writes nothing, per the shared dry-run
  convention above; `--json` is accepted as on every other command.

The install is fail-closed against whatever already occupies the target: a
symlink at the skill path, or an existing file whose bytes differ from the
repository payload, stops the install before anything is written — existing
project or global content is never overwritten. Re-running the install over
a byte-identical payload is a verified no-op. When the repository payload
has moved on to a newer `VERSION` than the recorded install, a re-run
updates in place — but only when every managed file still matches the
manifest's recorded hash: the update replaces managed files, removes
obsolete managed files only after verifying they are unchanged, and
preserves unrelated files. An equal `VERSION` is a verified no-op; if the
payload bytes for that same version have drifted from the recorded hashes,
the re-run refuses instead of replacing a same-version install. Local
drift, a missing managed file, a symlink, an invalid manifest, or a
downgrade (an older payload `VERSION`) refuses the update with the whole
target tree untouched.
The authoring-skill mode creates no profile-registry entry or profile-package
ownership manifest. Its skill-local `.omp-profile-installer.json` manifest
records the installed version and per-file hashes for versioned installs.
There is no dedicated remove command; to remove the skill, delete its
directory.

**Upgrading from the pre-rename skill.** CLI releases before the rename
installed the skill as `omp-profiles-skill` under
`.agents/skills/omp-profiles-skill/` (project scope) or
`$HOME/.agents/skills/omp-profiles-skill/` (global scope). The renamed skill
installs to a new path, and the CLI never migrates, renames, or deletes an
existing `omp-profiles-skill` directory — an old install is left exactly as
it is. To switch, remove the old directory yourself and install the renamed
skill with an updated CLI:

```sh
# Project scope resolves at the Git root, so remove the old install from
# there too — this anchored form works from any repository subdirectory:
rm -rf "$(git rev-parse --show-toplevel)/.agents/skills/omp-profiles-skill"   # project-scope install
rm -rf "$HOME/.agents/skills/omp-profiles-skill"                              # global-scope install
omp-profile install --authoring-skill --scope project   # or: --scope global
```

Installing the renamed `omp-profiles` skill requires an updated CLI binary;
older binaries only know the legacy `omp-profiles-skill`. Those older
binaries keep working: the canonical repository retains the legacy v1.0.0
source tree at `.agents/skills/omp-profiles-skill/`, so a released binary
still finds exactly the payload it expects at default HEAD. That legacy tree
is frozen at v1.0.0 — install with an updated CLI to get the renamed,
maintained skill.

## Profiles, install IDs, and shared agent directories

Each install ID maps to exactly one target. Re-installing under the same
install ID for the same target is an upsert; reusing an install ID for a
different profile package or target is refused before anything is mutated.

Several install IDs may target the **same agent directory** — for example
one target profile extended by two independent profile packages. This works
only when the installs are independent: each install owns only the files
and config keys it installed, tracked in its own ownership manifest. Any
overlap with
another install's files or config keys is refused before any mutation — no
install overwrites, deletes, or depends on another install's files.

## Alias name preflight

Two preflights protect the names an install introduces. Both run before
anything is mutated — including in a `--dry-run` that would create them.

1. **Registry collision (install ID).** If the install ID is already
   registered for a different profile package or target, the install stops
   and the error points you at the existing entry: update the existing
   install with `omp-profile update --install-id <name>`, or choose another
   `--install-id`.
2. **Executable collision (alias wrapper).** If `--alias C` is requested and
   an **executable file** named exactly `C` exists on your `PATH`, the
   install stops before touching the target or the profile — unless the
   install qualifies as an upsert of an existing install ID (see below).
   The error names the alias and the colliding executable path and
   suggests choosing another `--alias`. The install ID is *not* checked
   against `PATH`: it is an internal registry key and never becomes a
   command, so an install ID that happens to match a `PATH` executable
   name is allowed.

An install under an **already-registered** install ID for the same
profile package and the same resolved target is an intentional upsert, not a
collision. For a qualifying upsert, a requested `--alias` whose name
collides with an executable on `PATH` is tolerated — including when that
alias is newly supplied and was never set by an earlier install — and the
install proceeds normally. A colliding `--alias` is refused only when the
install does not qualify as an upsert: a new install ID, a different
profile package, or a different target. `update` remains the normal workflow for
refreshing an existing install, and `remove` and `status` are unchanged by
this preflight — all three only ever touch an install ID the registry
already holds.

Scope of the executable check:

- It matches **executable files on `PATH` only**. A non-executable file or
  a directory with the same name does not block an install.
- **Shell aliases and shell functions cannot be detected** — they live in
  your shell session, not on `PATH` — and are out of scope. If you defined
  `alias studio=...` in your shell, the installer cannot see it; pick a
  distinct alias anyway.

### Worked example: an existing `teddy` command

Say you have an executable at `/home/digi4care/.local/bin/teddy` (some
unrelated app), and you want the `omp-profile-example` package in an
OMP target profile named `teddy`:

```sh
# Blocked: the requested alias wrapper 'teddy' collides with the
# executable /home/digi4care/.local/bin/teddy — the installer stops
# before any target or profile change and suggests another alias.
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --target-profile teddy --alias teddy

# Works: install under the default install ID (the target profile name)
# with no alias wrapper; the install ID 'teddy' matching a PATH executable
# is allowed because it never becomes a command. Run OMP with
# `omp --profile teddy`.
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --target-profile teddy

# Works too: a distinct alias with no PATH collision; OMP also creates
# the 'omp-teddy' alias wrapper for `omp --profile teddy`.
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --target-profile teddy --alias omp-teddy
```

The install ID is only the installer's registry key — it does not shadow or
replace the external `teddy` app, and neither does an alias wrapper unless
its name collides (which the preflight refuses). You always run OMP with
`omp --profile teddy`; that selects the OMP **target profile** and does not
run the external `teddy` executable.

## File ownership collisions

Independent of the preflight above, the install transaction itself refuses
to touch anything it does not own, and these checks run before any
mutation, so a refused install leaves the target untouched. A fresh
install refuses every pre-existing file it has no ownership record for —
even one whose bytes exactly match the package's — plus any config key
already owned by another install ID. The single exception is a
pre-existing file reached through a supported main→profile link whose
live bytes match the package source: it is adopted as pre-existing rather
than refused. To resolve a collision, remove the owning install first
(`remove --install-id <name>`) or adjust the package.

An `update` is not a fresh install: it reconciles only the files its
ownership manifest records. A managed file whose live bytes still match
the recorded digest is replaced with the new package bytes. A managed
file you edited since install is preserved — the edit is never
overwritten — and a file you deleted stays deleted. Managed files the new
package version no longer ships are deleted when still unmodified, and
preserved on disk (released from ownership) when edited. The exception is
a managed file adopted at install as pre-existing — one reached through a
supported main→profile link whose live bytes matched the package source:
a source drop releases it from ownership without deleting it, however
closely its live bytes still match. Link drift on a managed
agent-directory path fails closed before any mutation; the guarantee is
narrower under a separate `--skills-dir` root. There, a skill file the new
package still ships behind a symlink component is refused as a collision
before anything is mutated, while an obsolete skill file whose path has
gained a symlink component is skipped — left on disk, not deleted — as the
rest of the update proceeds. `update` refuses to move an install to an
older package version (see
[Source, ref, and version selection](#source-ref-and-version-selection)).

## Package-relative extension paths

A package's `agent/config.yml` may list `extensions:` entries relative to the
package's `agent/` directory, so a package can ship its own extensions in the
payload without hardcoding install locations. Before anything is mutated, the
installer validates every relative entry: it must stay inside `agent/` (no
`..` traversal), name an existing regular file, and not be a symlink; any
violation fails the install. Valid relative entries resolve to the absolute
path of the copied file under the selected target agent directory, and only
the selected named profile's config is changed — never the global config or
another named profile. Absolute entries are kept unchanged.

On install, update, and dry-run the installer also preflights the payload's
canonical extension directory, `agent/extensions/`, for the entrypoints OMP
itself discovers and loads (OMP v19.4.0): top-level `.ts`/`.js` files,
one-level subdirectory `index.ts`/`index.js` files, and subdirectory
`package.json` `omp.extensions` (or legacy `pi.extensions`) entries. Any
such loadable entrypoint missing from `extensions:` fails the command before
anything is mutated, with a diagnostic naming the undeclared file. Helper
files are not entrypoints: a `.ts` file nested below the discovery depth, or
a subdirectory with neither a matching index file nor a manifest entry, is
never flagged. Extension modules outside `agent/extensions/` — elsewhere in
`agent/` or at absolute external paths — cannot be inferred automatically;
declaring those remains the package author's responsibility.

The selected config mode applies as usual for everything else. Under
`--config-merge` the merge is idempotent: existing entries are preserved and
already-registered resolved paths are not duplicated.

Registering the package's resolved extension entries is the single exception
to candidate-mode `config.yml.new` protection. Under the default candidate
mode, a pre-existing or user-edited selected named profile's active config
still receives the rest of the package config as `config.yml.new`, but the
package-owned resolved extension entries are added directly to the active
config: only those entries are inserted, every other config and extension
value is preserved, and the change is written atomically after a timestamped
backup. The installer records explicit ownership of the entries it added, so
a later `update` can refresh them and `remove` can clean them up. A malformed
active config or an invalid `extensions:` shape fails closed — the config is
not mutated at all. A `--dry-run` reports the target config, each resolved
absolute path, the minimal diff that would be applied, and the backup action,
without writing anything.

## Host diagnostics and shell completion

`omp-profile doctor` checks the local CLI/OMP environment, registered
installs, ownership manifests, and managed state. With no selector it checks
all registered installs; pass exactly one of `--install-id`,
`--target-profile`, or `--agent-dir` to narrow the target. It is read-only:
it does not run shell startup files, contact remote profile sources, or
repair state. `--json`
prints one JSON document. Exit code 1 means diagnostic errors were found;
warnings alone do not cause failure.

The command does not infer expected alias wrappers; alias names are not
part of the install registry. A detected installation without registry
ownership is
reported as unregistered data, not adopted or removed. If `omp-profile` itself
cannot run, use the manual CLI and OMP checks in this guide.

Generate shell completion scripts with `omp-profile completions bash`,
`omp-profile completions fish`, or `omp-profile completions zsh`. The
command writes to stdout and never edits shell startup files. Install each
script in the appropriate completion directory; after a CLI upgrade, generate
and install it again so the script matches the new command set.

For Zsh, the generated `_omp-profile` file must live in a directory on
`fpath`. For the README example's `~/.zfunc` directory, add
`fpath=(~/.zfunc $fpath)`, `autoload -Uz compinit`, and `compinit` to
`~/.zshrc`, then restart the shell. Bash loading depends on the installed
`bash-completion` setup; Fish loads scripts from its completions directory.


## Troubleshooting: `unknown install id`

`update`, `remove`, and `status` operate on install IDs already in the
registry. `unknown install id '<name>'` means no install is registered
under that exact name — install IDs are case-sensitive lowercase slugs, and
`update` never creates one. Inspect the registered install IDs with
`omp-profile profiles list`, which shows the discovered profiles and the
managed installs under each, and mind the difference between the install ID
(installer selector) and the target profile name (what `omp --profile`
uses):
they default to the same value but diverge as soon as you pass
`--install-id`.

There is no `rename` subcommand: the registered install ID remains the
lifecycle identifier for `update`, `remove`, and `status`, so choose it
deliberately at first install.
