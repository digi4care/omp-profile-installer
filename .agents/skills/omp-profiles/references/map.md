# Map: routing OMP profile authoring work

Route by what the work changes. The entries below are `references/*.md` files within one skill, not separate skills.

**Always load `shared-rules.md`** together with the selected route(s) — it holds the operating boundaries, normative source hierarchy, artifact-layer rules, and delivery format every route depends on and none repeat. Load nothing beyond `shared-rules.md` and the selected route(s).

For any behavior authoring, follow `development.md`'s version-pinning and
research gate before writing payload. The runtime and persona references are
version-scoped snapshots, not substitutes for verification against the target
OMP version.

| Work | Load |
|---|---|
| Choosing a profile mechanism for persona customization, system-prompt replacement/append/template, or worker (`RULES.md`) instructions | `shared-rules.md` + `development.md` + `persona-mechanisms.md` + `omp-runtime-flow.md` |
| OMP capability research or profile behavior design/change — new or existing profile (`agent/config.yml` semantics, extensions, hooks, `agents/`/`skills/` payload) | `shared-rules.md` + `development.md` + `omp-runtime-flow.md`; add `omp-source-map.md` when concrete OMP source starting points are needed |
| A new profile that needs both skeleton and behavior work | `shared-rules.md` + `scaffolding.md` + `development.md` + `omp-runtime-flow.md` |
| Package skeleton, manifest, README, schema aid, repository metadata, or README/GitHub copy only — no behavior change | `shared-rules.md` + `scaffolding.md` |

Reviewing existing work against the same rules follows the matching route. Route-specific procedures live only in the route files; OMP behavior facts are never answered from memory (see `development.md`).
