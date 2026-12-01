---
name: profile-authoring
description: Author and review standalone OMP profile packages (omp-profile installer kit). Use when researching, designing, creating, or validating an OMP profile repository — package layout, config.yml manifest vs agent/config.yml overlay, extensions, versioning, README, metadata, and dry-run validation.
---

# Profile authoring

**Status:** Recorded first version
**Goal:** produce OMP profile packages that satisfy the normative package specification, install cleanly through the `omp-profile` CLI, and make only claims their payload can prove.

## When to engage

Engage this skill when work concerns a standalone OMP profile package: researching what a profile can do, designing a new profile, creating or editing package files, or validating a package before publication. OMP behavior questions that arise while authoring are answered through the research method below, never from memory.

## Operating modes and side-effect limits

- **Default mode is research and design only.** Reading sources, drafting layouts, and writing plans in conversation is always in scope. Do not create or edit profile package files unless the user has explicitly requested profile creation (or a specific edit).
- **No install, publish, or VCS side effects by default.** Never run a real `omp-profile install` (only `--dry-run`), never publish a repository, and never stage, commit, or push merely because a profile is being created. Each of these requires its own explicit user request.
- **Profile changes never modify OMP core.** If a desired capability is missing from OMP, report it as a limitation or upstream request; do not patch the OMP installation.
- Editing the normative sources themselves (`omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md`, `PROFILE-README-TEMPLATE.md`, the example package, or the installer's shared `docs/`) is outside this skill's authority; propose changes to their owner instead.

## Normative sources

Two documents in the installer repository govern every package this skill touches; treat them as binding rules, not inspiration:

- `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md` — normative for package layout, manifest keys, payload handling, extension path resolution, versioning, and validation.
- `omp-profile-example/docs/PROFILE-README-TEMPLATE.md` — the required shape of the public profile README; every claim in it must be verifiable in the profile's own source files.

When this skill and the spec disagree, the spec wins. The example package at `omp-profile-example/profile/` is a valid fixture to imitate structurally; a standalone repository copies the *contents* of that `profile/` directory to its own root (no nested `profile/` level).

## Artifact layers — keep them separate

A package has distinct layers with different rules. Confusing them is the most common authoring defect:

| Layer | File(s) | Role |
|---|---|---|
| Package manifest | repository-root `config.yml` | Installer-facing manifest: `name` (kebab-case slug), `version` (SemVer), `description`, `installable: true`. Never installed. |
| OMP overlay | `agent/config.yml` | OMP configuration installed into the target profile; handled per config mode, never copied verbatim. Distinct file from the manifest despite the shared name. |
| Installed payload | `agent/` only | The only content the installer copies. No symlinks, no unsafe relative paths, no `..` traversal. |
| Human docs | root `README.md`, root `docs/` | Not payload. README follows the template; design records live in root `docs/`, not in the installer's shared `docs/`. |
| Changelog | root `CHANGELOG.md` | Exactly one, beside `config.yml`, outside `agent/`. |

## Extensions: declare what you ship

A profile that ships extension files (under `agent/extensions/` or elsewhere in the payload) **must declare every extension entrypoint it intends to activate** under `extensions:` in `agent/config.yml`. An undeclared extension file is copied with the payload but registered by nothing in the package: activation, update reconciliation, and `omp-profile remove` bookkeeping all cover only what `extensions:` declares. Whether such a file happens to load through some other mechanism (ambient discovery, a hand-edited user config) is not a package contract — never design a package whose activation or ownership relies on discovery outside its declared `extensions:` list. Check for this omission on every authoring and review pass.

**Filesystem cross-check — automated in the canonical scope, manual outside it.** The declaration contract has two directions, and the installer automates both where it can. Declared → file: every relative `extensions:` entry must name an existing regular file, checked before any mutation. File → declared: on install, dry-run, and update the installer preflights `agent/extensions/` for the entrypoints OMP v19.4.0 discovers — top-level `*.ts`/`*.js`, one-level subdirectory `index.ts`/`index.js`, and subdirectory `package.json` `omp.extensions`/legacy `pi.extensions` entries — and fails fast, before any mutation, on any such entrypoint not declared in `extensions:`, with a diagnostic naming the file. Helper files are not entrypoints and are never flagged: a `.ts` file below the discovery depth, or a subdirectory with neither a matching index nor a manifest entry, is ordinary payload. Outside that canonical location — extension modules elsewhere in `agent/`, and absolute external paths — nothing can infer intent: the schema aid below validates the config document alone, and the installer cannot know which of those files the package means to activate. So on every authoring and review pass, still list the extension files actually present in the payload and compare them against `agent/config.yml` `extensions:` — every intended entrypoint declared, nothing declared missing from the payload — with the manual cross-check required for anything outside `agent/extensions/`. Read the filesystem; do not trust the config to be complete.

Declaration rules from the spec:

- Relative entries resolve against the package's `agent/` directory (e.g. `- ./extensions/hello-world.ts`); absolute entries are kept unchanged.
- Relative entries must stay inside `agent/`, name an existing regular file, and not be a symlink; violations fail the install before any mutation.
- Registration is profile-scoped: resolved paths register only in the selected target profile's active config, and `omp-profile remove` withdraws exactly what the install recorded.

## Schema aid and its limits

This kit ships a local JSON Schema, `agent/profile-config.schema.json`, as an editor aid for the package's `agent/config.yml`. `agent/config.yml` references it with a YAML Language Server modeline as its first line:

```yaml
# yaml-language-server: $schema=./profile-config.schema.json
```

Be precise about what this is and proves:

- The schema lives inside `agent/` deliberately: only `agent/` is installed, so the relative `./profile-config.schema.json` reference resolves both in the source checkout and in the installed profile. Use the modeline, never a top-level `$schema` YAML key.
- It is a narrow, kit-owned aid for the `extensions:` field — **not** a complete OMP `config.yml` schema. OMP v19.4.0 ships no official JSON/YAML schema for `config.yml` (its only JSON schema, `packages/coding-agent/src/config/mcp-schema.json`, is MCP-only), so the kit schema deliberately permits the other OMP settings it does not describe. Never present it as full config validation, and never claim it is an official OMP schema.
- The schema requires `extensions:` to be an array whenever `agent/config.yml` exists; the kit convention is to write `extensions: []` when a profile ships no extensions. This is the kit's authoring convention, not an OMP requirement — do not attribute it to OMP.
- A schema validates the **config document alone**. It cannot inspect sibling files, so it **cannot** verify that a declared extension path exists in the payload, nor that every shipped extension file is declared. Never claim or imply that the schema annotation guarantees the file-to-config relationship; that guarantee comes from the installer's pre-mutation validation — declared → file plus the `agent/extensions/` entrypoint preflight — and, outside that scope, from the manual filesystem cross-check above.
- If a future OMP version ships an official `config.yml` schema, re-verify and prefer it for what it covers; absence at v19.4.0 is not proof of absence later.

## OMP capability research method

When authoring depends on OMP behavior (config keys, extension loading, skills, agents, hooks, limits), research it in this order and cite what you used:

1. **Pin the version.** Run `omp --version` and record it. Read version-matched sources — the tag or release matching that version — not `main`; note explicitly when only `main` was available. Do not assume the version observed today (19.4.0 at skill creation) is the target tomorrow.
2. **Start at the developer map.** OMP's `packages/coding-agent/DEVELOPMENT.md` is the route map of the codebase; use it to find the owning module before reading code.
3. **Docs, then source, then tests.** Check the version-matched user docs first, then the implementation, then the tests that pin the behavior. Prefer the strongest available evidence; tests and source outrank prose.
4. **Separate fact from inference.** Report what a source states, cite the path/URL and version, and label anything inferred. Never author package content against an unverified capability claim.

See `references/omp-source-map.md` for the concrete starting points.

## Versioning and changelog

- Each package is independently SemVer-versioned in the root `config.yml`, independent of `omp-profile` CLI releases.
- Bump the version for **every** payload or metadata change, including shipped documentation. Major: breaking user-facing contract; minor: additive backward-compatible behavior; patch: fixes/clarifications.
- Every bump gets a dated `CHANGELOG.md` entry describing the actual change in the same edit. One changelog, beside `config.yml`.

## README truthfulness and repository metadata

- The root README follows `PROFILE-README-TEMPLATE.md`. Every capability claim must be verifiable in `config.yml`, `agent/RULES.md`, `agent/config.yml`, `agent/agents/`, or `agent/skills/`. Describe implemented routing and limits, not aspirations; delete inapplicable template sections rather than leaving placeholders. An empty "Limits" section on a non-trivial profile is a smell.
- The README must link to the `omp-profile-installer` repository so readers can find the CLI.
- Publication-readiness includes GitHub repository metadata: a Description consistent with the manifest `description`, plus the `omp-profile` topic and `omp-profiles` where possible (both preferred). These are repository settings, not `config.yml` keys. Setting them happens only with access, tooling, and an explicit publish request; otherwise report the exact outstanding action rather than claiming completion. Never edit metadata on an unrelated repository.

## Validation: dry-run only

The canonical package validation is a preview, never a real install by default:

```sh
PROFILE_SLUG=your-profile-slug
PROFILE_TMP=$(mktemp -d)
trap 'rm -rf "$PROFILE_TMP"' EXIT
omp-profile list --source .          # name, version, description as expected
omp-profile install --profile "$PROFILE_SLUG" --source . \
  --dry-run --agent-dir "$PROFILE_TMP/agent"
```

- Confirm the dry-run plan and file set — including the resolved extension paths and their target profile — before reporting a package as valid.
- The dry run runs the same pre-mutation checks as a real install, including the `agent/extensions/` entrypoint preflight: an OMP-discoverable entrypoint under `agent/extensions/` that is missing from `extensions:` fails the dry run with a fail-fast diagnostic naming the undeclared file. Treat that diagnostic as a validation finding — declare the entrypoint (or move the file out of the canonical directory if it is not meant to activate) and re-run — never as an installer defect to work around.
- Never drop `--dry-run` to "finish" validation; a real install must target a persistent profile and requires an explicit user request.
- Profile repositories are not Rust crates: package validation is the installer CLI contract above, not `cargo` gates.

## Standard delivery

Report concisely:

1. Mode used (research/design vs. explicitly requested creation) and the files read or written (full paths).
2. Decisions made and the spec/template section each rests on.
3. Validation performed, with the exact commands and observed output — or the explicit statement that validation was not run and why.
4. Unverified assumptions, version uncertainty, and open questions routed to the requester.
