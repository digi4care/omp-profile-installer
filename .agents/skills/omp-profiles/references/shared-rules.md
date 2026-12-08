# Shared rules for OMP profile authoring

These rules apply to every route (`scaffolding.md`, `development.md`, `persona-mechanisms.md`, and `omp-runtime-flow.md`) and are stated only here; the route files rely on them without repeating them.

## Operating modes and side-effect limits

- **Default mode is research and design only.** Reading sources, drafting layouts, and writing plans in conversation is always in scope. Do not create or edit profile package files unless the user has explicitly requested profile creation (or a specific edit).
- **No install, publish, or VCS side effects by default.** Never run a real `omp-profile install` (only `--dry-run`), never publish a repository, and never stage, commit, or push merely because a profile is being created or changed. Each of these requires its own explicit user request.
- **Profile changes never modify OMP core.** If a desired capability is missing from OMP, report it as a limitation or upstream request; do not patch the OMP installation.
- Editing the normative sources themselves (`omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md`, `PROFILE-README-TEMPLATE.md`, the example package, or the installer's shared `docs/`) is outside this skill's authority; propose changes to their owner instead.

## Normative sources

Two documents in the installer repository govern every package this skill touches; treat them as binding rules, not inspiration:

- `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md` — normative for package layout, manifest keys, payload handling, extension path resolution, versioning, and validation.
- `omp-profile-example/docs/PROFILE-README-TEMPLATE.md` — the required shape of the public profile README; every claim in it must be verifiable in the profile's own source files.

When this skill and the spec disagree, the spec wins. The example package at `omp-profile-example/profile/` is a valid fixture to imitate structurally; a standalone repository copies the *contents* of that `profile/` directory to its own root (no nested `profile/` level).

## Artifact layers — keep them separate

A package has distinct layers with different rules. Confusing them is the most common authoring defect — in particular the two files both named `config.yml`:

| Layer | File(s) | Role |
|---|---|---|
| Package manifest | repository-root `config.yml` | Installer-facing manifest: `name` (kebab-case slug), `version` (SemVer), `description`, `installable: true`. Never installed. |
| OMP overlay | `agent/config.yml` | OMP configuration installed into the target profile; handled per config mode, never copied verbatim. Distinct file from the manifest despite the shared name. |
| Installed payload | `agent/` only | The only content the installer copies. No symlinks, no unsafe relative paths, no `..` traversal. |
| Human docs | root `README.md`, root `docs/` | Not payload. README follows the template; design records live in root `docs/`, not in the installer's shared `docs/`. |
| Changelog | root `CHANGELOG.md` | Exactly one, beside `config.yml`, outside `agent/`. |
| Profile runtime | `~/.omp/profiles/<profile>/` on the user's machine | The live, profile-scoped OMP environment a package installs into — roughly a dedicated OMP installation. Not part of the package. |
| Installer CLI | `omp-profile` | Manages, discovers, and installs packages. It is not the profile runtime. |

TTSR is available in the profile structure — a profile-runtime mechanism. For a concrete use case, discuss how it fits and inspect the exact settings/behavior as needed; do not cast its availability as uncertain.

## Standard delivery

Report concisely:

1. Mode used (research/design vs. explicitly requested creation/edit), the route(s) used (scaffolding / development / both), and the files read or written (full paths).
2. Decisions made and the spec/template section each rests on.
3. Validation performed, with the exact commands and observed output — or the explicit statement that validation was not run and why.
4. Unverified assumptions, version uncertainty, and open questions routed to the requester.
