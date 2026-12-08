---
name: omp-profiles
description: Create and maintain OMP profile packages for the omp-profile installer, including profile README/GitHub copy; use also when improving this tooling repository's own README or GitHub Description. Use for work on a profile package's config.yml, agent/config.yml, extensions, hooks, versioning, or validation. Use when choosing profile mechanisms or behavior across prompts, context/rules, skills, commands, task agents, extensions, and TTSR — including persona customization, system-prompt replacement/append/template behavior, and worker (RULES.md) instructions.
---

# OMP profile authoring

**Status:** Recorded first version
**Goal:** produce and evolve standalone OMP profile packages that satisfy the normative package specification, install cleanly through the `omp-profile` CLI, and make only claims their payload can prove — with behavior designed on verified, version-matched OMP capabilities.

## When not to use this skill

Stop if the task is generic standalone `SKILL.md` authoring without an OMP
profile package — writing or editing a skill that has no package `config.yml`
manifest, no `agent/` payload, and is not installed or validated through the
`omp-profile` installer. This skill covers OMP profile packages and this
tooling repository's README/GitHub Description copy only.

## Loading this skill

This skill is lazy-loaded through a map. Do **not** load every file under `references/` by default.

1. Always read `references/map.md` first; it routes the work to the correct reference file(s).
2. Load `references/shared-rules.md` plus only the route(s) the map selects. Load `references/omp-source-map.md` only when the development route needs concrete OMP source starting points.
