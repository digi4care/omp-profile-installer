# Route: developing profile behavior

Route-specific procedures for researching and changing what a profile *does* — for a new or existing OMP profile package. The shared rules — operating modes and side-effect limits, normative sources, artifact layers, delivery format — live in `shared-rules.md`, apply here, and are not repeated.

## When to engage

Engage this route when work concerns what a profile *does*: researching OMP capabilities (config keys, extension loading, skills, agents, hooks, limits), designing behavior changes, or editing the `agent/` payload, `agent/config.yml`, extensions, or hooks of a new or existing package. Reviewing behavior changes against the declaration contract below is also in scope. OMP behavior questions are answered through the research method below, never from memory.

Package and repository structure for a new package — skeleton, manifest, README, schema aid, repository metadata — belongs to the scaffolding route (`scaffolding.md`). A new profile uses both routes: `scaffolding.md` for the package skeleton, this route for researching and designing what it does. The canonical versioning policy and dry-run validation procedure also live in `scaffolding.md`; this route applies them by reference rather than restating them.

## Designing behavior use-case first

Design what a profile *does* from modeled use cases, evaluated against the profile runtime (`~/.omp/profiles/<profile>/`, `shared-rules.md`) — not from mechanisms. TTSR is an available profile-runtime mechanism: compare it for modeled use cases broadly and choose and configure it when it fits the desired behavior — never enable a generic or default TTSR pattern without a use case behind it.

1. **Model the scenarios** against the profile runtime: actor, trigger, task, context.
2. **State the desired observable outcome per scenario** — what the user concretely sees or can do differently. Mechanisms are out of scope here.
3. **Name constraints and failure patterns** — what the profile must never do, and which failures or risks the behavior must prevent or surface.
4. **Compare and select mechanisms.** For each scenario, compare candidate mechanisms — TTSR among them — and prefer the narrowest one adequate for the desired behavior. Configure TTSR against the profile runtime only where it fits; for exact TTSR settings and semantics, inspect version-matched sources at the target OMP version (docs → source → tests below) before authoring config — availability is settled, precise behavior is a separate question.
5. **Define acceptance per scenario** — one checkable statement each, validated against the profile runtime after implementation.

Two validation levels stay distinct: the dry run in `scaffolding.md` performs package/install-plan validation (payload, declarations) — it checks nothing about runtime behavior; per-scenario runtime claims require their own evidence from the profile runtime. The public description of the intended user lives in the README guidance (`scaffolding.md`) — model scenarios against that audience, do not restate copy guidance here.

## Applying the runtime flow before writing content

Every profile behavior proposal must record, before any content is written:

- **Scenario and outcome:** the scenario/outcome being served (from the use-case
  model above).
- **Minimum sufficient mechanism:** the narrowest mechanism that achieves it,
  selected from the effects taxonomy and distinctions in
  `omp-runtime-flow.md` (prompt content vs capability/invocation vs on-demand
  knowledge vs subagent dispatch vs runtime intervention). Prefer the narrowest
  adequate mechanism; do not enable a generic/default pattern (e.g. TTSR)
  without a scenario behind it.
- **Target file, scope, and audience:** the exact payload file(s) touched, their
  installed scope, and who consumes them (main agent vs task subagent).
- **Alternatives considered:** at least one alternative and why it was rejected.

No writing of profile content (payload files, `agent/config.yml`, extensions,
hooks) may start until this choice is recorded. Exact capabilities are verified
through the version-matched research method above; `omp-runtime-flow.md` is a
v19.4.9 snapshot and is not a substitute for target-version verification.

## OMP capability research method

When authoring depends on OMP behavior (config keys, extension loading, skills, agents, hooks, limits), research it in this order and cite what you used:

1. **Pin the version.** Run `omp --version` and record it. Read version-matched sources — the tag or release matching that version — not `main`; note explicitly when only `main` was available. Do not assume a version observed in an earlier run or recorded in this skill is the target; re-run `omp --version` and use the matching tag/release for every authoring pass.
2. **Start at the developer map.** OMP's `packages/coding-agent/DEVELOPMENT.md` is the route map of the codebase; use it to find the owning module before reading code.
3. **Docs, then source, then tests.** Check the version-matched user docs first, then the implementation, then the tests that pin the behavior. Prefer the strongest available evidence; tests and source outrank prose.
4. **Separate fact from inference.** Report what a source states, cite the path/URL and version, and label anything inferred. Never author package content against an unverified capability claim.

See `omp-source-map.md` (same directory) for the concrete starting points.

## Extensions: declare what you ship

A profile that ships extension files (under `agent/extensions/` or elsewhere in the payload) **must declare every extension entrypoint it intends to activate** under `extensions:` in `agent/config.yml`. An undeclared extension file is copied with the payload but registered by nothing in the package: activation, update reconciliation, and `omp-profile remove` bookkeeping all cover only what `extensions:` declares. Whether such a file happens to load through some other mechanism (ambient discovery, a hand-edited user config) is not a package contract — never design a package whose activation or ownership relies on discovery outside its declared `extensions:` list. Check for this omission on every authoring and review pass.

**Filesystem cross-check — automated in the canonical scope, manual outside it.** The declaration contract has two directions, and the installer automates both where it can. Declared → file: every relative `extensions:` entry must name an existing regular file, checked before any mutation. File → declared: on install, dry-run, and update the installer preflights `agent/extensions/` for the entrypoints OMP v19.4.0 discovers — top-level `*.ts`/`*.js`, one-level subdirectory `index.ts`/`index.js`, and subdirectory `package.json` `omp.extensions`/legacy `pi.extensions` entries — and fails fast, before any mutation, on any such entrypoint not declared in `extensions:`, with a diagnostic naming the file. Helper files are not entrypoints and are never flagged: a `.ts` file below the discovery depth, or a subdirectory with neither a matching index nor a manifest entry, is ordinary payload. Outside that canonical location — extension modules elsewhere in `agent/`, and absolute external paths — nothing can infer intent: the schema aid (see `scaffolding.md`) validates the config document alone, and the installer cannot know which of those files the package means to activate. So on every authoring and review pass, still list the extension files actually present in the payload and compare them against `agent/config.yml` `extensions:` — every intended entrypoint declared, nothing declared missing from the payload — with the manual cross-check required for anything outside `agent/extensions/`. Read the filesystem; do not trust the config to be complete.

Declaration rules from the spec:

- Relative entries resolve against the package's `agent/` directory (e.g. `- ./extensions/hello-world.ts`); absolute entries are kept unchanged.
- Relative entries must stay inside `agent/`, name an existing regular file, and not be a symlink; violations fail the install before any mutation.
- Registration is profile-scoped: resolved paths register only in the selected target profile's active config, and `omp-profile remove` withdraws exactly what the install recorded.

## Applying behavior changes

- Behavior changes live in `agent/` — the only installed payload — and in `agent/config.yml`; design records live in root `docs/`, not in the installer's shared `docs/` (layer rules: `shared-rules.md`).
- Every payload or metadata change requires a version bump and a dated changelog entry; apply the versioning policy in `scaffolding.md`.
- Validate every behavior change with the dry-run-only procedure in `scaffolding.md` before reporting it valid; a real install requires its own explicit user request.
