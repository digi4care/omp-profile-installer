# Reference: persona, system-prompt, and worker-instruction mechanisms

A lazy-loaded, scenario-based decision aid for choosing how an OMP profile shapes the agent's persona, system prompt, and instructions for task subagents. Persona-specific choice detail lives here; broader runtime mechanics (prompt assembly, discovery, TTSR, commands, extensions, task-agent inheritance) live in `omp-runtime-flow.md` and are not duplicated here. Facts below are verified against tagged sources at `v19.4.8` of `can1357/oh-my-pi`; re-verify at the target version before authoring against them (`development.md` research method). This file is not a clone of the upstream docs — it selects what a profile author needs per use case and points at the exact-version sources.

## Where profile files land

A named profile's user directory is `~/.omp/profiles/<name>/agent` (exact-version docs); a package's `agent/` overlay installs into the selected profile, so payload files below reach that directory. OMP resolves user-scope files from the profile's agent directory via a profile-aware `getAgentDir()` (exact-version docs; corroborated by source comments).

## Mechanism selection by use case

| Desired behavior | Mechanism | Package payload file | Key facts |
|---|---|---|---|
| Persona-only replacement | `PERSONALITY.md` | `agent/PERSONALITY.md` | Read only from the user agent dir (`system-prompt.ts:138-160`) — **no project lookup**. Replaces the configured personality preset text only; rest of the system prompt is untouched (`system-prompt.ts:951-958`). |
| Append instructions while preserving the default prompt | Append system prompt | `agent/APPEND_SYSTEM.md` | Project-first, then user discovery (`main.ts:1535-1537`); rendered in the trailing project-context footer (`sdk.ts:4811`, `system-prompt.ts:1219`). Explicit CLI prompt flags outrank discovery (`main.ts:1521-1533`). |
| Full default instruction-template replacement | `SYSTEM.md` | `agent/SYSTEM.md` | Replaces the default instruction template, so its embedded personality/tool/workflow/delegation/internal-URL/command-catalog prose is omitted — but generated skills/rules and the `project-prompt.md` footer remain, and provider tool schemas are separate and also remain. Project-then-user discovery. |
| Dynamic template | `SYSTEM_TEMPLATE.md` | `agent/SYSTEM_TEMPLATE.md` | Replaces the instruction block; only data explicitly referenced by the template is rendered; append prompt stays separate in the footer. Within each scope, plain `SYSTEM` beats `SYSTEM_TEMPLATE` (`system-prompt.ts:286-306`). |
| Shared rules for task subagents (workers) | `RULES.md` | `agent/RULES.md` | Task subagents receive `RULES.md` (`context-files.md`); it is one mechanism for worker-facing instructions, alongside inherited context and other applicable channels. |

## Task-subagent inheritance (persona-specific consequences)

Task subagents receive a deliberately reduced context; the full inheritance
list and mechanism are in `omp-runtime-flow.md` §8 (Task agents). Persona-specific
consequences for profile authors:

- Task subagents inherit `CLAUDE.md` and `RULES.md`. `AGENTS.md` is filtered
  by basename, but its `@` import text and `contextFiles.extra` can still flow
  into their context; do not treat the file or related imported context as
  wholly absent.
- Persona text and the append prompt (`APPEND_SYSTEM.md`) do not reach task
  subagents.
- Config `personality: none` skips the override lookup and omits the personality
  block.

Design consequence: put shared worker instructions in `RULES.md`, while
accounting for inherited `CLAUDE.md` and other context that may flow through
imports or `contextFiles.extra`.

## The `persona.md` caveat

`persona.md` is not a special filename — OMP has no personality handling under that name. A file under any nonstandard name is discovered only when included in `contextFiles.extra`; when loaded it is ordinary extra context, not the personality block. `contextFiles.extra` supports both the project and the active user/profile agent directory, per that setting's scope, so "extra context" is not necessarily project context. If the intent is persona replacement, use `PERSONALITY.md` per the table above; if the intent is extra context text, any name via `contextFiles.extra` works identically.

## Project precedence — exact scope

Project `.omp/` precedence applies **only** to files with project discovery: prompt files (`SYSTEM.md`/`SYSTEM_TEMPLATE.md`, project-first then user, `system-prompt.ts:286-306`) and `APPEND_SYSTEM.md` (project first, then user, `main.ts:1535-1537`). `PERSONALITY.md` has no project lookup at all, so a project cannot override a profile-installed persona. Explicit CLI prompt flags outrank both scopes (`main.ts:1521-1533`).

## Source citations and test coverage

Verified against `can1357/oh-my-pi` tag `v19.4.8`:

- Docs: `docs/system-prompt-customization.md`, `docs/context-files.md`, `docs/task-agent-discovery.md` (all at the `v19.4.8` tag).
- Source: `packages/coding-agent/src/system-prompt.ts`, `sdk.ts`, `main.ts`, `task/executor.ts` (line refs inline above, all at the tag).

Test coverage: `test/append-prompt-provenance.test.ts` and `test/sdk-system-prompt-template.test.ts` (read, not run) cover append-prompt and template behavior. `test/system-prompt-personality.test.ts` covers `PERSONALITY.md` replacement and `personality: none`; `test/discovery/custom-context-files.test.ts` covers `contextFiles.extra` discovery, including user-agent-directory loading. These files were read, not run. The `AGENTS.md` subagent-filter claim above cites version-matched docs and source; this reference makes no test-coverage claim for it.
