# Route: scaffolding a new profile package

Route-specific procedures for creating a new standalone OMP profile package. The shared rules — operating modes and side-effect limits, normative sources, artifact layers, delivery format — live in `shared-rules.md`, apply here, and are not repeated.

## When to engage

Engage this route when creating a new standalone OMP profile package: laying out the repository, writing the manifest and README, setting up the schema aid, establishing versioning and repository metadata, and validating the package before first publication. Reviewing an existing package's skeleton against the same rules is also in scope.

Designing or changing what a profile *does* — OMP capability research, `agent/config.yml` semantics, extensions, hooks, payload behavior — belongs to the development route (`development.md`), for new packages and existing ones alike. A new profile uses both routes: this one for the package skeleton, `development.md` for its behavior. When scaffolding needs an OMP behavior fact (which config keys exist, how extension loading works), read `development.md` and `omp-source-map.md`; never answer OMP behavior questions from memory and never duplicate that research here.

## Package skeleton

Build the new repository from the example fixture: copy the *contents* of `omp-profile-example/profile/` to the repository root (no nested `profile/` level) and adapt each layer per the artifact-layer rules in `shared-rules.md`. A complete new package contains:

- root `config.yml` — the installer-facing manifest (`name` as kebab-case slug, `version` as SemVer, `description`, `installable: true`);
- root `README.md` — following `omp-profile-example/docs/PROFILE-README-TEMPLATE.md`;
- root `CHANGELOG.md` — one dated entry for the initial version;
- `agent/config.yml` — the OMP overlay, with the schema-aid modeline;
- `agent/profile-config.schema.json` — copied from the kit;
- the intended payload under `agent/` (`RULES.md`, `agents/`, `skills/`, `extensions/` as applicable).

## README truthfulness and repository metadata

- The root README follows `PROFILE-README-TEMPLATE.md`. Every capability claim must be verifiable in `config.yml`, `agent/RULES.md`, `agent/config.yml`, `agent/agents/`, or `agent/skills/`. Describe implemented routing and limits, not aspirations; delete inapplicable template sections rather than leaving placeholders. An empty "Limits" section on a non-trivial profile is a smell.
- The README must link to the `omp-profile-installer` repository so readers can find the CLI.
- Publication-readiness includes GitHub repository metadata: a Description consistent with the manifest `description`, plus the `omp-profile` topic and `omp-profiles` where possible (both preferred). These are repository settings, not `config.yml` keys. Setting them happens only with access, tooling, and an explicit publish request; otherwise report the exact outstanding action rather than claiming completion. Never edit metadata on an unrelated repository.

## Schema aid and its limits

Copy the kit's schema aid into every new package: keep `agent/profile-config.schema.json` at that exact path and reference it from `agent/config.yml` with a YAML Language Server modeline as the file's first line:

```yaml
# yaml-language-server: $schema=./profile-config.schema.json
```

Use the modeline, never a top-level `$schema` YAML key; the schema file lives inside `agent/` deliberately, so the relative reference resolves both in the source checkout and in the installed profile.

Operational essentials:

- Treat the schema as a narrow, kit-owned editor aid for the `extensions:` field — **never** present it as a complete OMP `config.yml` schema or an official OMP artifact. It deliberately permits the other OMP settings it does not describe; the version-pinned evidence for that design lives in `omp-source-map.md` (re-verify there at the target OMP version).
- Write `extensions: []` when a profile ships no extensions — a kit authoring convention, not an OMP requirement; do not attribute it to OMP.
- The schema validates the **config document alone**: it cannot verify the file-to-config relationship (declared path exists, shipped entrypoints declared). Filesystem validation comes from the installer's pre-mutation entrypoint preflight, which the dry run below executes, and from the manual cross-check owned by `development.md`.

The normative rationale and full contract live in `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md`, §Schema modeline for `agent/config.yml`.

## Extensions in a new package

If the new package ships extension files, declare every entrypoint under `extensions:` in `agent/config.yml` from the first commit. The declaration contract, the filesystem cross-check, and the declaration rules live in `development.md` (single source); the dry-run validation below runs the installer's entrypoint preflight and catches omissions.

## Versioning and changelog

- Each package is independently SemVer-versioned in the root `config.yml`, independent of `omp-profile` CLI releases.
- Bump the version for **every** payload or metadata change, including shipped documentation. Major: breaking user-facing contract; minor: additive backward-compatible behavior; patch: fixes/clarifications.
- Every bump gets a dated `CHANGELOG.md` entry describing the actual change in the same edit. One changelog, beside `config.yml`.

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
