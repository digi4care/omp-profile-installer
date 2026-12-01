---
name: omp-profile-authoring
description: Author standalone Oh My Pi (OMP) profile packages (omp-profile installer kit). Use when creating a new OMP profile repository from scratch — package skeleton, root config.yml manifest, README, schema aid, versioning, dry-run validation — or when researching OMP capabilities and designing or changing profile behavior for a new or existing profile — agent/config.yml semantics, extensions, hooks, agents/skills payload.
---

# OMP profile authoring

**Status:** Recorded first version
**Goal:** produce and evolve standalone OMP profile packages that satisfy the normative package specification, install cleanly through the `omp-profile` CLI, and make only claims their payload can prove — with behavior designed on verified, version-matched OMP capabilities.

## Loading this skill

This skill is lazy-loaded through a map. Do **not** load every file under `references/` by default.

1. Always read `references/map.md` first; it routes the work to the correct reference file(s).
2. Load `references/shared-rules.md` plus only the route(s) the map selects. Load `references/omp-source-map.md` only when the development route needs concrete OMP source starting points.
