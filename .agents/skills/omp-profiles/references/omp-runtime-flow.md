# OMP runtime flow reference (profile behavior)

Canonical reference for how OMP assembles prompts, discovers context/rules/skills/
agents/extensions, and intervenes at runtime. Use this for any profile behavior
work — new or existing profile — before choosing mechanisms or writing payload
content. Load via `map.md` on the behavior routes.

**Scope:** oh-my-pi (OMP) **v19.4.9** (`can1357/oh-my-pi` @ tag `v19.4.9`,
commit `67e3ac158b31c811b126d7e0e201ce62c60001b7`). Research-only document:
describes runtime behavior; no code or tests are changed by it.

**Target-version check (required):** before relying on any fact here for a
different OMP version, re-verify against that version's docs/source/tests. This
document is a v19.4.9 snapshot; absence or wording at v19.4.9 is not proof for
another version. Run `omp --version`, read version-matched sources (tag/release,
not `main` unless no tag exists, and say so), and cite what you used. See
`development.md` research method and `omp-source-map.md`.

Base URL for all citations: `https://github.com/can1357/oh-my-pi/blob/v19.4.9/`

Citation path convention: upstream `docs/...` paths are repository-root-relative (base URL above); `src/...` and `test/...` entries are under `packages/coding-agent/` (e.g. `packages/coding-agent/src/...`). No path uses `packages/coding-agent/docs/...`.

## 1. Legend: fact vs inference

- **Fact** — stated by the v19.4.9 source/docs cited for that item.
- **Inference** — derived from source structure or ordering; not an explicit
  documented guarantee. Flagged inline as `[Inference]`.
- **Caveat** — a limit of this research (see §13).

## 2. Package payload → runtime boundary (local contract)

Only `agent/` is installed. The root `config.yml` is the installer manifest
(separate, never installed); `agent/config.yml` is the OMP overlay, handled by
config mode; extension paths are declared and profile-scoped. This is the
package-side contract from `PROFILE-PACKAGE-SPEC.md` (installer repo), not
OMP upstream behavior.

```mermaid
flowchart LR
    Root[root config.yml<br/>installer manifest] -. not installed .-> Inst[omp-profile CLI]
    Agent[agent/ payload] -->|install/copy| Prof[~/.omp/profiles/&lt;name&gt;/agent]
    Prof -->|overlay via profile-aware getAgentDir| OMP[OMP runtime]
    Ext[agent/config.yml extensions:] -->|declared, profile-scoped| OMP
```

## 3. High-level startup / discovery flow

```mermaid
flowchart TD
    A[CLI entry cli.ts] --> B[main.ts]
    B --> C[createAgentSession sdk.ts]
    C --> D[Extension loading loader.ts]
    D --> E[Context files discovery]
    E --> F[Rules bucketing bucketRules]
    F --> G[Skills discovery 3 passes]
    G --> H[System prompt build buildSystemPrompt]
    H --> I[Session ready]
    I --> J[Slash/command dispatch on /...]
    I --> K[TTSR streaming monitor]
    I --> L[Task agent spawn merge order]
```

Fact: startup entry points are `packages/coding-agent/src/cli.ts`,
`src/main.ts`, and `src/sdk.ts` (`createAgentSession`).
(Fact: `packages/coding-agent/DEVELOPMENT.md`.)

`[Inference]` The diagram presents a plausible serial ordering; exact
initialization/discovery ordering outside the documented entry points is not
fully established by the cited docs. Treat intermediate ordering as inferred
unless a cited source states it.

## 4. Startup and session creation

- **Fact:** CLI entry `src/cli.ts` → `src/main.ts` → `src/sdk.ts`
  `createAgentSession`.
- **Fact:** System prompt inputs are resolved via `applyResolvedSystemPromptInputs`
  in `src/main.ts`.
- **Fact:** `discoverSystemPromptOverride`, `buildSystemPrompt`, and
  `BuildSystemPromptOptions` live in `src/system-prompt.ts`.
- **Fact:** Prompt templates live under `src/prompts/system/`.
- **Fact:** Extensions load from `src/extensibility/extensions/loader.ts`,
  with built-in discovery in `src/discovery/builtin.ts` and SDK wiring in
  `src/sdk.ts`.

## 5. Prompt assembly and context

### 5.1 Block layout

- **Fact:** Block 0 is the default or custom `SYSTEM.md` / template.
- **Fact:** cwd-dependent sections trail inside `<project-context>`.
- **Fact:** A generated append (memory / autolearn / MCP) precedes the user
  append.
- **Fact:** Personality applies to the main agent only; task agents get none;
  advisor/watchdog get none.
- **Fact:** A user-level `PERSONALITY.md` (active agent dir, profile- and
  XDG-aware; no project-level lookup) replaces the selected preset's text in the
  personality block. `personality: none` still omits the block entirely, as do
  print/JSON modes; an empty or unreadable file falls back to the configured
  preset with a logged warning. Task subagents always run with `none`
  (`docs/system-prompt-customization.md`, "Replace the personality block").
- **Fact:** The cache boundary sits before the first `<project-context>` /
  `<memories>`.

### 5.2 Static vs dynamic (template route)

- **Fact:** Docs sections "Block layout and prompt caching" and "Template
  route" describe the layout (`docs/system-prompt-customization.md`).
- **Fact:** Static, cwd-independent blocks (including mounted tool docs)
  precede cwd/project context.
- **Fact:** The template source is read once at launch; later rebuilds
  rerender the in-memory source with live data/settings; changed source files
  are not re-read. `[Inference]` this is a performance-oriented caching of
  the template source, not a live file watch.
- **Fact:** Mounted tool docs are prompt content when referenced by the
  template; omission means absent.

### 5.3 Prompt assembly diagram

```mermaid
flowchart LR
    B0[Block 0: SYSTEM.md/template incl. personality block: preset or PERSONALITY.md] --> Static[Static cwd-independent blocks incl. mounted tool docs]
    Static --> Cwd[project-context: cwd sections]
    Cwd --> Gen[Generated append memory/autolearn/MCP]
    Gen --> User[User append]
    Note[Cache boundary before first project-context/memories] -.-> Cwd
```

### 5.4 Prompt precedence and personality scope (profile authoring)

- **Fact:** Prompt flags outrank discovery: explicit prompt inputs (resolved via
  `applyResolvedSystemPromptInputs` in `src/main.ts`) take precedence over
  discovered prompt files.
- **Fact:** Within discovered scopes, project scope precedes user scope; within
  the same scope, a literal `SYSTEM.md` wins over `SYSTEM_TEMPLATE.md`
  (template route). A per-model template applies only when no custom source
  is present.
- **Fact:** `PERSONALITY.md` is read only from the active agent dir (profile-
  and XDG-aware; no project-level lookup) and replaces the selected preset's
  text in the personality block. `personality: none` omits the block
  entirely, as do print/JSON modes; an empty/unreadable file falls back to
  the configured preset with a logged warning. Task subagents always run with
  `none`.
- **Fact (source):** `docs/system-prompt-customization.md` §§"Inputs and
  precedence", "Inputs by session type", "Replace the personality block";
  `src/system-prompt.ts` (`loadPersonalityOverride()`, `PERSONALITY_SPECS`,
  `discoverSystemPromptOverride()`, `buildSystemPrompt()`). Direct docs/source
  evidence, not execution evidence.
- **Inference:** The exact precedence matrix for every flag combination is
  inferred from the documented input table; do not treat as an exhaustive
  guarantee. Keep the distinction between `SYSTEM.md`/`SYSTEM_TEMPLATE.md`/
  `APPEND_SYSTEM.md`/`PERSONALITY.md` placements when authoring profiles.

## 6. Context files and rules

- **Fact:** Context files are documented in `docs/context-files.md`; rule
  matching in `docs/rulebook-matching-pipeline.md`; discovery under
  `src/capability/` and `src/discovery/`.
- **Fact:** Context files appear in `<repo-rules>` within project context.
- **Fact:** Task subagents drop `AGENTS.md` but retain `CLAUDE.md` and
  `RULES.md`.
- **Fact:** `bucketRules(...)` produces three buckets: TTSR, always-apply,
  and rulebook.
  - always-apply bodies are injected into the prompt.
  - rulebook entries are advisory (name/glob/description); details are
    fetched via `rule://<name>`.

### 6.1 Rule injection diagram

```mermaid
flowchart TD
    CR[Context files] --> RR[repo-rules in project context]
    BR[bucketRules] --> TTSR[TTSR triggers]
    BR --> AA[always-apply bodies injected into prompt]
    BR --> RB[rulebook advisory name/glob/description]
    RB --> RuleURL[rule://name details]
```

## 7. Skills

- **Fact:** Documented in `docs/skills.md`; code in `src/extensibility/skills.ts`,
  `src/discovery/builtin.ts`, `src/internal-urls/skill-protocol.ts`.
- **Fact:** Three discovery passes: providers, custom dirs, managed/autolearn.
- **Fact:** The prompt exposes skill metadata only if a tool declares
  `readsSkillUris`.
- **Fact:** Hidden skills remain reachable via `skill://` and `/skill:<name>`.
- **Fact:** Task agents receive session skills filtered by a `skills`
  allowlist.
- **Fact:** Actual skill bodies are accessed on demand via `skill://` or
  invocation `/skill:<name>`.

## 8. Task agents

- **Fact:** Documented in `docs/task-agent-discovery.md`; code in
  `src/task/discovery.ts`, `src/task/agents.ts`, `src/task/types.ts`.
- **Fact:** Merge order (first-wins on exact name):
  1. project `.omp/agents`
  2. user `.omp/agents`
  3. extension
  4. marketplace
  5. bundled
- **Fact:** Task agents drop `AGENTS.md`, inherit `CLAUDE.md` and `RULES.md`.
  AGENTS.md filtering is by basename, but `@` import text and
  `contextFiles.extra` still flow into the subagent context. Append is not
  passed; personality is `none`. Skills are filtered by allowlist; MCP/tools
  are inherited subject to spawn scope.
- **Fact:** A task agent has its own role/assignment block; no append;
  personality none; skills can be allowlisted; MCP/tools inherited with scope
  rules. Exact nested distinctions are intentionally not exhaustive here.
- **Fact (source):** `docs/system-prompt-customization.md` (input-by-session
  table), `docs/context-files.md`, `docs/task-agent-discovery.md`. Direct
  docs/source evidence; not execution evidence.
- **Evidence limit:** Targeted assertions now cover inheritance of
  `CLAUDE.md`/`RULES.md` and ordinary context, and exclusion of `AGENTS.md`,
  `APPEND_SYSTEM.md`, and `PERSONALITY.md` (see §13.1). The complete
  file-variant/tool-scope matrix remains untested.

### 8.1 Task-agent differences diagram

```mermaid
flowchart TD
    Main[Main agent] -->|personality yes| P0[Personality applied]
    Main -->|append yes| A0[User append applied]
    Task[Task agent] -->|personality none| P1[No personality]
    Task -->|no append| A1[No append]
    Task -->|drops AGENTS.md| D0[AGENTS.md dropped]
    Task -->|keeps CLAUDE.md, RULES.md| K0[CLAUDE.md + RULES.md kept]
    Task -->|skills allowlist| S0[Session skills filtered]
    Task -->|inherits MCP| M0[MCP tools/instructions inherited]
```

## 9. Extensions

- **Fact:** Documented in `docs/extension-loading.md` and `docs/extensions.md`;
  code in `src/extensibility/extensions/loader.ts`, `src/discovery/builtin.ts`,
  `src/sdk.ts`.
- **Fact:** Load order: native `.omp/extensions`, JS/TS hook factories,
  installed plugins, configured paths.
- **Fact:** Extensions expose capabilities two ways: direct Extension API registration (e.g. tools/commands via `registerX`) versus package resources discovered through providers (skills, rules, file commands, hooks, prompts, MCP). Not all capabilities are direct `registerX` APIs. (docs/extensions.md, docs/extension-loading.md)
- **Fact:** Live settings/cwd changes suspend/resume governed sources
  without re-evaluating modules. `[Inference]` this implies module evaluation
  is not repeated on settings/cwd changes.

## 10. TTSR (runtime intervention)

- **Fact:** Documented in `docs/ttsr-injection-lifecycle.md` and
  `docs/rulebook-matching-pipeline.md`.
- **Fact:** Rules register at session construction.
- **Fact:** Triggers: regex / AST / judged-question.
- **Fact:** Streaming monitors assistant text, thinking, and tool deltas (and
  finalized args).
- **Fact:** Interrupting match → abort + retry with `ttsr-interrupt.md`.
  Retry path uses an ~50 ms delay and guards retry-token/prompt-generation/
  target-message handling (per source audit; exact guards not reproduced here).
- **Fact:** Non-interrupt tool match → passive reminder injected after the
  tool result (deferred, not an abort).
- **Fact:** Prose match → schedules a follow-up notice
  (`ttsr-prose-notice.md`), distinct from the interrupt retry path.
- **Fact:** Repeat policies: once / after-gap / always; gaps; persistence and
  resume are documented.
- **Fact:** TTSR is runtime-intervening, unlike the advisory rulebook; it is
  not a universal correctness guarantee.
- **Fact (source):** `docs/ttsr-injection-lifecycle.md`;
  `src/session/ttsr-coordinator.ts`, `src/session/ttsr-outputs.ts`,
  `src/session/agent-session.ts`. Direct docs/source evidence. Focused
  coordinator tests cover coordinator behavior; separate pre-existing
  `AgentSession` tests exercise TTSR resume gates through scripted stream
  events, not a live external provider (see §13.1).

### 10.1 TTSR lifecycle diagram

```mermaid
flowchart TD
    S[Streaming deltas text/thinking/tool] --> M{Match?}
    M -->|interrupting| I[Abort + retry with ttsr-interrupt.md]
    M -->|non-interrupt tool| R[Reminder after tool result]
    M -->|prose| F[Follow-up ttsr-injection]
    M -->|none| S
    I --> S
    R --> S
    F --> S
```

## 11. Command types

### 11.1 Slash commands (invocation mechanism)

- **Fact:** Markdown providers discover/dedupe by capability priority.
- **Fact:** The shared built-in slash registry is checked before
  `AgentSession.prompt(...)` in TUI and ACP/RPC modes
  (`docs/slash-command-internals.md` §5); a built-in can consume input or
  return residual prompt text.
- **Fact:** After that boundary, `AgentSession.prompt(...)` processes slash
  input in this order when `expandPromptTemplates !== false`:
  1. extension commands (`#tryExecuteExtensionCommand`)
  2. TypeScript custom commands and MCP prompt commands
     (`#tryExecuteCustomCommand`)
  3. file-based slash commands (`expandSlashCommand`)
  4. prompt templates (`expandPromptTemplate`)
  5. delivery (idle: sent immediately; streaming: queued by
     `streamingBehavior`)
- **Fact:** Unknown slash falls through as ordinary prompt text (reaches
  delivery as ordinary prompt text).
- **Fact:** Slash commands are an invocation mechanism, not inherently prompt
  text.
- **Fact:** `runCommands:false` skips the extension-command and custom-command handlers (steps 1–2) but still expands file slash commands and prompt templates (steps 3–4); `expandPromptTemplates:false` bypasses all four stages. (docs/slash-command-internals.md)
- **Fact (source):** `docs/slash-command-internals.md` §5;
  `src/session/agent-session.ts` (`#prompt`, `#tryExecuteExtensionCommand`).
  Direct docs/source evidence. Focused tests cover dispatch priority across
  extension/custom/file/template commands and unknown-slash delivery; the
  isolated ACP `/mcp resources` assertion also passed (see §13.1).
### 11.2 Extension commands

- **Fact:** Documented in `docs/extensions.md`; code in
  `src/extensibility/extensions/loader.ts` (`registerCommand`) and
  `runner.ts` (`getRegisteredCommands`, `getCommand`, `addExtensions`).
- **Fact:** Extension commands run before file/custom commands. On name
  collision: a later-loaded extension wins over an earlier extension command;
  a built-in command name collision is skipped with a warning. Handler
  executes immediately, even while streaming.
- **Fact:** Handler is immediate (even while streaming) and is not model text
  unless the handler itself sends a prompt.
- **Fact (source):** `docs/extensions.md`;
  `src/extensibility/extensions/runner.ts` (`getRegisteredCommands`,
  `getCommand`, `addExtensions`). Direct docs/source evidence. Focused tests
  cover built-in collision precedence, dispatch priority, and command
  execution while a provider stream remains active (see §13.1).

### 11.3 Tool commands

- **Fact:** Documented in `docs/system-prompt-customization.md`
  (`mountedCommands`, `toolCommandDocs`, `hasDynamicToolCommands`); code in
  `src/tools/tool-commands.ts` (`isMountableAsToolCommand`), `src/system-prompt.ts`,
  and `src/prompts/system/system-prompt.md` (`# Tool Commands`).
- **Fact:** Distinct from slash commands: discoverable tools may be unmounted
  from top-level schemas and installed as bash commands.
- **Fact:** Their docs become system-prompt content when nonempty/referenced.
- **Fact:** `dynamic:true` marks external summaries as third-party text.

### 11.4 Command-type diagram

```mermaid
flowchart TD
    Slash[Slash command /...] --> BuiltIn[Shared built-in registry]
    BuiltIn -->|consume/return residual| Boundary[before AgentSession.prompt]
    Boundary --> Dispatch[AgentSession.prompt dispatch]
    Dispatch --> ExtCmd[Extension commands]
    ExtCmd --> CustomTS[Custom TS + MCP prompt commands]
    CustomTS --> SlashFile[file-based slash commands]
    SlashFile --> PromptTpl[prompt templates]
    PromptTpl --> Delivery[delivery]
    Delivery -->|unknown slash| Text[ordinary text]
    ToolCmd[Tool command mounted bash] --> SysPrompt[system-prompt content]
    ExtCmd2[Extension command handler] -->|immediate| Stream[even while streaming]
```

## 12. Effects taxonomy

| Concern | Mechanism | Where it lands |
|---|---|---|
| Prompt content (content in prompt) | always-apply rule bodies; mounted tool docs; generated append; system/custom/template prompt files (SYSTEM.md, SYSTEM_TEMPLATE.md, APPEND_SYSTEM.md, PERSONALITY.md); context-file prompt content | system prompt blocks |
| Capability / invocation | slash commands, extension commands, tool commands | dispatch / handler / bash, not necessarily prompt text |
| On-demand knowledge | skills (`skill://`, `/skill:<name>`); rulebook (`rule://`) | fetched on demand |
| Specialized subagent definition/dispatch | task agents (merge order, allowlists) | spawned subagent context |
| Runtime intervention | TTSR triggers during streaming | abort/retry/reminder/follow-up |

- **Fact:** always-apply bodies are injected into the prompt (§6).
- **Fact:** Tool command docs become system-prompt content (§11.3).
- **Fact:** TTSR is runtime-intervening, unlike advisory rulebook (§10).
- **Fact:** Slash commands are an invocation mechanism, not inherently
  prompt text (§11.1).
- **Fact:** Extensions can contribute multiple capabilities (§9).

Keep category distinctions useful, not falsely exclusive.

## 13. Evidence and limits (research only)

- Findings are scoped to **OMP v19.4.9**, tag commit
  `67e3ac158b31c811b126d7e0e201ce62c60001b7`; no version-diff was performed.
- QA verified the exact checkout, installed frozen dependencies with Bun
  1.4.5 (the repo declares `bun@>=1.4.4`), and confirmed `bun.lock` unchanged.
- The official `@oh-my-pi/pi-natives-linux-x64@19.4.9` tarball matched the
  registry SHA-512; its manifest matched the package/version/host, and its
  loaded build version was `19.4.9`.
- Focused test assertions did execute. Results below are only for those
  assertions; no full suite was run.

### 13.1 Focused test evidence

| Area | Test files / assertions | Executed result | Remaining gap |
|---|---|---|---|
| Prompt precedence / personality | `system-prompt-template.test.ts`, `system-prompt-personality.test.ts` | 32 passed, 0 failed; 88 expectations; 486 ms | Cases outside these test assertions |
| Task-agent inheritance | `task/agent-skill-allowlist.test.ts`, `task/executor-pass-through.test.ts`, `task/executor-subagent-reminders.test.ts`; final focused run also included `cli-no-context-files.test.ts` | Baseline: 66 passed, 0 failed; 237 expectations; 2.92 s. Final inheritance run: 6 passed, 0 failed; 54 assertions; 1.61 s. Targeted assertions cover inherited `CLAUDE.md`/`RULES.md` and ordinary context, and exclusion of `AGENTS.md`, `APPEND_SYSTEM.md`, and `PERSONALITY.md`. | Complete file-variant/tool-scope matrix remains untested |
| Slash dispatch | `agent-session-prompt-dispatch-race.test.ts`, `agent-session-subagent-commands.test.ts`, `acp-builtins.test.ts`, `prompt-templates.test.ts` | Baseline: 171 passed, 1 failed; 495 expectations; 5.80 s. Isolated ACP `/mcp resources` rerun: 1 passed, 99 filtered; 2 expectations; 555 ms. Test-only patch run of `agent-session-subagent-commands.test.ts`: 4 passed, 0 failed; 14 expectations; 0.928 s. Covers built-in collision precedence, dispatch priority across extension/custom/file/template, and unknown-slash delivery. | Full dispatch behavior outside these assertions |
| Extension commands | Four targeted cases in `extensions-runner.test.ts`; `agent-session-extension-command-admission.test.ts` | Runner cases: 4 passed, 0 failed; 11 expectations; 604 ms. Admission test: 2 passed, 0 failed; 8 expectations; 0.855 s; includes execution while provider stream remains active. | Cases outside these targeted assertions |
| TTSR coordinator | `ttsr-coordinator-buffer.test.ts` | 18 passed, 0 failed; 58 expectations; 168 ms | Other coordinator paths |
| TTSR AgentSession resume gates | `agent-session-concurrent.test.ts`, `AgentSession TTSR resume gate` | 2 passed, 0 failed; 10 expectations; 0.832 s. Existing tests drive `AgentSession` through a scripted Agent stream/event seam; not a live external provider. | Live external-provider behavior and unasserted runtime paths |

The initial slash failure was `/mcp resources`: it expected no configured
servers/resources but observed a Context7 skill resource under ambient
configuration. The isolated rerun used isolated HOME, XDG, OMP config, and MCP
environment; it passed. This supports configuration leakage as the probable
cause, not a confirmed production defect. The test runner did not print
captured output on the passing rerun; the matcher passed, but the exact
emitted text, including which alternative matched, was not directly observed.

### 13.2 Environment and cleanup

- The first native-addon source build attempt failed after 45.4 s because
  `wasmtime-c-api-impl v36.0.23` could not spawn `cmake`; no CMake or other
  system tool was installed, so QA used the official version-matched addon.

- Tests ran in an isolated checkout of exact OMP v19.4.9 commit
  `67e3ac158b31c811b126d7e0e201ce62c60001b7`, using Bun 1.4.5, isolated
  HOME/XDG/OMP state, and the official native addon whose published SHA-512
  matched.
- The original focused baseline and subsequent test-only patch runs were
  separate. The isolated exact-tag OMP checkout was modified in four test
  files for the patch runs, then restored and removed. The installer
  repository/worktree was not modified. The test-only diff was exported
  separately (SHA-256
  `1eb3b1fc2df3dad3718803011a24c980840a7eacd5e3ff8aec5b8a8e4f4d094d`) and
  contains only those four test-file changes—no production code, configuration,
  manifests, or lockfiles. No full suite was run.
- Temporary checkouts, homes, and downloaded addon archives were removed;
  shared caches were left untouched.

Version-matched docs and source support the mechanics described above.
Executed tests confirm only the assertions listed in §13.1; do not extend
those results to untested cases.

- Full command discovery order is not deeply established beyond documented
  dispatch order.
- Extension/rule discovery and prompt ordering are partly inferred from
  source structure.
- “Dynamic system prompt” is not an exact upstream term. Template-based
  conditional/dynamic prompt construction is documented in
  `docs/system-prompt-customization.md`; `dynamic:true` separately marks
  third-party mounted tool-command summaries.
- Items marked `[Inference]` are not explicit guarantees; startup/discovery
  ordering outside documented initialization is inferred.

## 14. Citations (consolidated)

- Base: `https://github.com/can1357/oh-my-pi/blob/v19.4.9/`
- `DEVELOPMENT.md` (repository root)
- `docs/system-prompt-customization.md`
- `docs/context-files.md`
- `docs/rulebook-matching-pipeline.md`
- `docs/skills.md`
- `docs/task-agent-discovery.md`
- `docs/extension-loading.md`
- `docs/extensions.md`
- `docs/ttsr-injection-lifecycle.md`
- `docs/slash-command-internals.md`
- `packages/coding-agent/src/cli.ts`
- `packages/coding-agent/src/main.ts`
- `packages/coding-agent/src/sdk.ts`
- `packages/coding-agent/src/system-prompt.ts`
- `packages/coding-agent/src/prompts/system/`
- `packages/coding-agent/src/capability/`
- `packages/coding-agent/src/discovery/`
- `packages/coding-agent/src/extensibility/skills.ts`
- `packages/coding-agent/src/discovery/builtin.ts`
- `packages/coding-agent/src/internal-urls/skill-protocol.ts`
- `packages/coding-agent/src/task/discovery.ts`
- `packages/coding-agent/src/task/agents.ts`
- `packages/coding-agent/src/task/types.ts`
- `packages/coding-agent/src/extensibility/extensions/loader.ts`
- `packages/coding-agent/src/extensibility/extensions/runner.ts`
- `packages/coding-agent/src/session/agent-session.ts`
- `packages/coding-agent/src/session/ttsr-coordinator.ts`
- `packages/coding-agent/src/session/ttsr-outputs.ts`
- `packages/coding-agent/src/tools/tool-commands.ts`
- `packages/coding-agent/src/prompts/system/system-prompt.md`
- `packages/coding-agent/test/extensibility/slash-command-argument-hint.test.ts`
- Local contract: `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md` (installer repo)
