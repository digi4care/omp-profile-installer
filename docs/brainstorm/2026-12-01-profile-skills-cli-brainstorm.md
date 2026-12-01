---
date: 2026-12-01
topic: "profile-skills-cli"
status: brainstorm-source
---

# Brainstorm: CLI support for installing repository-managed profile skills into shared (user/project) locations

Separate workstream from the approved skill-split work: this explores the user's idea that the `omp-profile` CLI might accept a flag such as `--skills` to download and install skills globally, with candidate locations `((~|./)(.agents|.omp))`. Exploration only — no implementation, no CLI or docs changes are proposed here.

## Problem and context

The `omp-profile` CLI (this repository, v0.5.1) installs profile packages (`config.yml` + `agent/` overlay) into OMP target profiles. A package's `agent/skills/*` already installs into the target profile's agent directory (`<agentDir>/skills/`), and `--skills-dir <path>` can route `skills/*` to an explicit external root instead; the recorded root is tracked in the ownership manifest so update/remove manage it safely (README Configuration Matrix; CHANGELOG "Add optional `--skills-dir`…"; `src/main.rs:149-151`; `src/install.rs:516-620`). What does not exist: a way to install *only* skills from a repository source, or to target a shared user-level or project-level skill location that every OMP profile (or every agent tool) sees.

The user's hypothesis names four candidate roots: `~/.agents`, `./.agents`, `~/.omp`, `./.omp`. Version-matched research against OMP v19.4.0 (the version this repo's source map pins; `.agents/skills/omp-profile-authoring/references/omp-source-map.md`) shows this mapping needs one material correction — see Facts.

## Goals

- Decide whether the CLI should support installing repository-managed skills into shared locations at all (including the option of building nothing).
- If yes: choose a command shape (`install --skills` vs a separate subcommand), explicit vs implicit targets, and an ownership/collision policy.
- Recognition of progress: the user can approve or reject a direction with the discovery facts and trade-offs below on the table.

## Constraints and preferences

- Confirmed constraints:
  - OMP skill discovery is versioned behavior; paths verified at v19.4.0 must be re-verified at the target version before implementation (repo convention: `omp --version`, then tag-matched sources).
  - The installer's core invariants: per-install ownership manifests, edit-aware removal, fail-closed collision refusal, locked registry under the XDG state root (`docs/installer-guide.md`, README Design Decisions).
  - `--source` is always explicit (`github:OWNER/REPO`, HTTPS GitHub URL, or local path); the CLI picks no source implicitly (README Known Limitations).
- User preferences (stated): a `--skills`-style flag; locations along the `((~|./)(.agents|.omp))` pattern; this is a separate brainstorm from the approved skill split.
- Unknown or tentative constraints: whether skills-only install (no config/overlay) is the real want, vs "share one profile's skills across profiles"; whether project-level skills are meant to be committed to a repo.

## Verified facts (OMP v19.4.0, cited)

Skill discovery (`docs/skills.md`, `packages/coding-agent/src/discovery/builtin.ts`, `…/discovery/agents.ts`, `…/discovery/skillshare.ts`, `packages/utils/src/dirs.ts` — all at tag `v19.4.0` of `can1357/oh-my-pi`):

- Layout: `<skills-root>/<skill-name>/SKILL.md`, one level, non-recursive, for all conventional providers and `skills.customDirectories`.
- **native provider (priority 100):** project skills at `.omp/skills`, walking up from cwd (closest first; home is never treated as a project); user skills at `<agentDir>/skills`, where the agent dir is profile-scoped: `~/.omp/agent` for the default profile, `~/.omp/profiles/<name>/agent` for a named profile (`CONFIG_DIR_NAME = ".omp"`, overridable via `PI_CONFIG_DIR`; `dirs.ts:29,122`; `builtin.ts` `loadSkills`).
- **agents provider (priority 70 group):** user skills at `~/.agent/skills` **and** `~/.agents/skills`; project skills at `.agent/skills` / `.agents/skills` at each ancestor up to the repo root (home excluded); own toggles `enableAgentsUser`/`enableAgentsProject` (`agents.ts:31,124-167`).
- **skillshare provider (priority 95):** OMP already has a native skill installer — `omp skill install @scope/name[@version|range|tag]` against a Skillshare registry; unpacked store `~/.omp/skillshare/@scope/name/<version>/`; pins in `.omp/skills.lock.json` (project, walk-up) and `<agentDir>/skills.lock.json` (user) (`skillshare.ts`, `skillshare/installer.ts`). It is registry-only: no git-URL or local-path install at v19.4.0.
- **omp-managed (priority 5):** `~/.omp/agent/managed-skills`, OMP-owned auto-learn output — not a CLI target.
- `skills.customDirectories` setting adds arbitrary scan roots (non-recursive, description required); an authored skill outranks a same-named registry skill; identical duplicates collapse, differing ones are namespaced.

**Correction to the location hypothesis:** of the four candidates, three are real discovery roots — `~/.agents/skills`, `./.agents/skills`, `./.omp/skills` — but **`~/.omp/skills` is not discovered at v19.4.0**. `~/.omp` is the config root; the user-level native location is the *profile agent dir* (`~/.omp/agent/skills` or `~/.omp/profiles/<name>/agent/skills`) — exactly where the existing `install` already places a package's skills. So "install into `~/.omp` globally" has no inert-free reading: the honest user-level native target is per-profile, and the honest cross-profile user target is `~/.agents/skills`.

CLI-side facts: the bundled example package ships no skills (`omp-profile-example/profile/agent/` = `config.yml`, `extensions/`, `profile-config.schema.json`, `RULES.md`); subcommand surface today is `list / install / remove / profiles / status / update / self-update / doctor / completions` (`src/main.rs:82-104`).

## Assumptions and unknowns

- Assumption (unvalidated): the motivating case is reusing the same skills across several OMP profiles, or shipping project-level skills from a repo, without installing a whole profile per target. No demand evidence beyond the user's suggestion.
- Unknown: whether the Skillshare registry accepts arbitrary publishers or can be self-hosted. If yes, OMP's native `omp skill install` may cover "download and install skills" without any new CLI surface; if no, a git-source skills install is a genuine gap OMP does not fill.
- Unknown: whether project-scope skills should be committed to the repository (team-shared, then the CLI must not "own" them) or kept local (then CLI ownership/removal applies).
- Unknown: how much `~/.agents` is shared with non-OMP agent tools in practice; writing there affects every tool that reads the convention.

## Explored options

**A. No CLI support (status quo + documentation).** Users already have: per-profile skill delivery via normal `install`; `--skills-dir` to route a package's skills to any explicit root (including `~/.agents/skills` or `./.omp/skills`) during a full install; manual copy/symlink into `~/.agents/skills`; `skills.customDirectories`; and OMP-native `omp skill install` for registry skills. Cost: zero new surface, zero new ownership semantics. Gap left open: no skills-only install from a git source, and no friendly named scopes. Trade-off: the gap is real but narrow, and partially covered by `--skills-dir` plus manual steps.

**B. `omp-profile install --skills` modifier.** During a normal profile install, route the package's skills to a named shared scope instead of (or in addition to) the profile agent dir. Reuses source resolution, registry, and ownership wholesale. Trade-offs: semantics get muddy — most of `install`'s contract (target profile, config modes, alias wrappers) is meaningless for a shared skills drop; it still cannot do a skills-*only* install; and "global" output from a per-profile command blurs the registry's install-ID → target model.

**C. Separate `omp-profile skills install` subcommand.** Skills-only install from the same explicit `--source` model, with explicit targets: `--user` (resolve to `~/.agents/skills`), `--project` (resolve to repo-root `.agents/skills` or `.omp/skills`), and/or an explicit root escape hatch (generalizing today's `--skills-dir`). Reuses the source cache, ownership manifest, and edit-aware removal machinery, but with its own registry target identity (the shared root, not a profile). Clearer contract, no overloaded flags, testable in isolation; cost: a new subcommand family, a second target model in the registry, and new collision policy decisions for shared roots.

**D. Config-level indirection instead of file copying.** Install skills once into a canonical store (e.g. under the XDG data root) and register that store via `skills.customDirectories` in the relevant config(s). Avoids duplicating files across roots and avoids writing into the cross-tool `~/.agents` tree; leverages machinery the installer already has (config ownership). Trade-offs: edits user config rather than placing files; project `customDirectories` *replaces* the global list (array setting), so project scope needs care; custom-directory skills have their own precedence/description rules; discovery changes in OMP (version drift) affect the setting contract too.

## Evaluation

- Supported by evidence: the three real shared roots and the `~/.omp/skills` correction (cited above); `--skills-dir` already covers arbitrary roots within a full install; OMP-native registry install exists and is registry-only at v19.4.0; identical-skill duplicates across roots collapse by realpath, so a shared root plus per-profile copies would not double-list.
- Assumptions/interpretations: the cross-profile reuse motivation; the belief that a separate subcommand is safer than a modifier (inference from how much of `install`'s contract would be dead weight under `--skills`).
- Counterarguments and risks: (1) building C/D duplicates functionality OMP may absorb or already offers via Skillshare; (2) shared roots break the installer's clean ownership story — a skill in `~/.agents/skills` can be edited by the user, another tool, or another install, and edit-aware removal across installs sharing one root is unsolved in the current registry model; (3) project-scope installs write into user repositories (commit noise, CI surprises, unclear commit-vs-local intent); (4) version drift: every hardcoded root must be re-verified per OMP release, the burden this repo already carries for extension discovery; (5) name collisions in shared roots namespace or shadow skills in ways users may not expect.
- Confidence: high on the v19.4.0 discovery facts (primary sources cited); moderate on the recommendation, pending the Skillshare-publishing and demand unknowns.

## Recommendation

If the user wants any CLI support here, prefer **C (a separate `omp-profile skills install` subcommand)** over `install --skills`: the target model, ownership domain, and collision semantics differ fundamentally from profile installs, and a modifier flag would either inherit meaningless surface (target profile, config modes, alias) or silently redefine it. Make targets **explicit**: named scopes (`--user`, `--project`) that resolve to version-verified roots, plus an explicit-root escape hatch; never default to an implicit cwd-derived project. Do not target `~/.omp/skills` — it is inert at v19.4.0; the honest targets are `~/.agents/skills` (user, cross-tool), repo-root `.agents/skills` or `.omp/skills` (project), and the per-profile agent dir (already served by `install`). Before committing to C, answer the strategic unknown: if the Skillshare registry is openly publishable/self-hostable, documenting or bridging to `omp skill install` may be the smaller, more OMP-native path than a parallel installer.

## Decision needed from the user

1. Build anything at all, or close this as "covered by `--skills-dir` + OMP-native mechanisms + docs" (option A)?
2. If building: command shape — separate `skills install` subcommand (recommended) vs `install --skills` modifier — and which scopes ship first (user / project / explicit root)?
3. Ownership policy in shared roots: fail-closed on any pre-existing same-named skill (today's collision posture), or an explicit overwrite/namespace mode?
4. Should the Skillshare-registry question (open publishing / self-hosting at the then-current OMP version) be researched before any design work?

## Unresolved questions

- Project-root resolution rule for `--project` (nearest `.git` anchor, matching OMP's walk-up?) and whether project skills are committed or local.
- Registry schema for shared roots: one install ID per (source, root)? How do update/remove behave when several installs share `~/.agents/skills`?
- Interaction with existing `--skills-dir`: subsumed by `skills install --root`, kept as-is, or deprecated?
- Whether `~/.agent` (singular) should also be written, or only `~/.agents` — both are discovered at v19.4.0; writing both duplicates content.

## Evidence and next inquiries

- Evidence: this repo — `README.md` (Configuration Matrix, Design Decisions), `CHANGELOG.md` (`--skills-dir` entry), `src/main.rs:82-263`, `src/install.rs:516-620`, `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md`, `docs/installer-guide.md`. OMP v19.4.0 (tag-matched): `docs/skills.md`, `packages/coding-agent/src/discovery/builtin.ts`, `…/discovery/agents.ts`, `…/discovery/skillshare.ts`, `…/skillshare/installer.ts`, `packages/utils/src/dirs.ts` (`https://github.com/can1357/oh-my-pi/tree/v19.4.0`). Local corroboration: this session's own skills load from both `~/.agents/skills/` (agents provider) and `~/.omp/profiles/digital-product-studio/agent/skills/` (native, named-profile agent dir).
- Next inquiries: Skillshare registry publishing/self-hosting story (OMP repo + `omp skill install --help` on a live install); one user conversation confirming the motivating case (cross-profile reuse vs project skills vs skills-only git installs).

## Handoff notes

Before a design document: pin the OMP version and re-verify every root against it; decide option A/B/C/D and the scope set; define the shared-root ownership/collision policy and the registry target identity; define project-root resolution and the committed-vs-local stance; decide the fate of `--skills-dir`; and specify re-verification steps per OMP release. Do not invent answers to the open questions above — they are user decisions or require the listed research.
