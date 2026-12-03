# OMP source map for profile authoring

Concrete starting points for the research method in `development.md`. Paths are in
the public `can1357/oh-my-pi` repository unless noted. Always read them at the
tag matching the target OMP version (`omp --version`), e.g.
`https://github.com/can1357/oh-my-pi/blob/v19.4.0/<path>`; use `main` only
when no matching tag exists, and say so.

This map is a **router, not an encyclopedia**: it points each capability
question at the owning doc and code directory so you read the authoritative
source instead of guessing. If a domain is missing here or a path has moved,
fall back to the developer map — never invent a path.

## Route map (the authority)

- `packages/coding-agent/DEVELOPMENT.md` — OMP's own developer map of the
  codebase, current at v19.4.0. It links every subsystem to its authoritative
  `docs/` reference and its owning `src/` directory, and its "Extending omp"
  table routes each kind of addition (tool, extension, hook, slash command,
  skill, marketplace plugin, MCP server, provider) to its starting point.
  **Cite it as the route whenever a domain below is too coarse** — it is the
  reliable path for anything not covered here.

## Capability router

Docs paths are relative to the repo-root `docs/` tree; code paths to
`packages/coding-agent/src/`. Docs first, then code, then the tests beside the
owning module (tests pin behavior and outrank prose).

| Capability question | Docs to read | Code starting points |
|---|---|---|
| System prompt, personality, session/plan/task titles | `docs/system-prompt-customization.md` | `system-prompt.ts`; `prompts/` (prompt assets, incl. `prompts/system/title-system.md`, `title-fork.md`, `title-card.md` for title generation) |
| Context files, rules, skills | `docs/context-files.md`, `docs/rulebook-matching-pipeline.md`, `docs/skills.md` | `capability/`, `discovery/` |
| Task agents, plan mode, goals, collab | `docs/task-agent-discovery.md`, `docs/tools/task.md`, `docs/collab.md`, `docs/agent-hub.md` | `task/`, `plan-mode/`, `goals/`, `irc/`, `collab/` |
| Advisor / watchdog | `docs/advisor-watchdog.md` | `advisor/` |
| Extensions, hooks, custom tools/commands, plugins | `docs/extensions.md`, `docs/extension-loading.md`, `docs/hooks.md`, `docs/custom-tools.md`, `docs/slash-command-internals.md`, `docs/marketplace.md`, `docs/plugin-manager-installer-plumbing.md`; authoring guides: `docs/skills/authoring-extensions.md`, `docs/skills/authoring-hooks.md`, `docs/skills/authoring-marketplaces.md` | `extensibility/` (hook types at `extensibility/hooks/types.ts`), `slash-commands/` |
| MCP servers and tools | `docs/mcp-config.md`, `docs/mcp-runtime-lifecycle.md`, `docs/mcp-protocol-transports.md`, `docs/mcp-server-tool-authoring.md` | `mcp/` |
| Providers, models, settings, auth, env | `docs/settings.md`, `docs/config-usage.md`, `docs/models.md`, `docs/providers.md`, `docs/adding-a-provider.md`, `docs/local-models.md`, `docs/environment-variables.md`, `docs/secrets.md`, `docs/auth-broker-gateway.md` | `config/`, `registry/`, `secrets/` |
| Memory, autolearn, autoresearch | `docs/memory.md`, `docs/mnemosyne-memory-backend.md`, `docs/autoresearch.md`; memory tools: `docs/tools/recall.md`, `docs/tools/retain.md`, `docs/tools/reflect.md` | `memories/`, `memory-backend/`, `mnemopi/`, `hindsight/`, `autolearn/`, `autoresearch/` |
| Tool execution: browser, LSP, debug, SSH, shell/eval | `docs/tools/browser.md`, `docs/tools/web_search.md`, `docs/lsp-config.md`, `docs/tools/lsp.md`, `docs/tools/debug.md`, `docs/bash-tool-runtime.md`, `docs/tools/bash.md`, `docs/python-repl.md`, `docs/tools/eval.md`; per-tool reference: `docs/tools/` | `web/`, `exa/`, `lsp/`, `dap/`, `debug/`, `ssh/`, `exec/`, `eval/` |
| TUI, theme, keybindings, session behavior | `docs/tui.md`, `docs/tui-core-renderer.md`, `docs/tui-runtime-internals.md`, `docs/theme.md`, `docs/keybindings.md`, `docs/session.md`, `docs/session-tree-plan.md`, `docs/compaction.md`, `docs/tree.md` | `modes/`, `session/` |
| Built-in tool gating and approval | `docs/approval-mode.md`, `docs/resolve-tool-runtime.md`, `docs/blob-artifact-architecture.md` | `tools/` (`BUILTIN_TOOLS`/`HIDDEN_TOOLS` registry in `tools/index.ts`) |

Cautions:

- `packages/coding-agent/src/config/mcp-schema.json` is a JSON schema for
  **MCP** configuration, not for `agent/config.yml`; do not cite it as a
  config.yml schema.
- The router lists only paths present in the v19.4.0 developer map (title
  assets additionally verified under `src/prompts/system/`). Re-verify at the
  target version; absence at one version is not proof of absence later.

## Installer-side normative sources (this repository)

These govern the **package**, not OMP behavior. Keep the two kinds of truth
separate: OMP docs/code answer "what can a profile configure?"; these answer
"what may a package contain and claim?".

- `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md` — normative package
  contract: layout, manifest keys, payload rules, extension path resolution,
  versioning, validation.
- `omp-profile-example/docs/PROFILE-README-TEMPLATE.md` — README shape and
  truthfulness rules.
- `omp-profile-example/profile/` — complete example package fixture
  (`config.yml`, `CHANGELOG.md`, `agent/config.yml` with a declared relative
  `extensions:` entry and schema modeline, `agent/profile-config.schema.json`,
  `agent/RULES.md`, `agent/extensions/hello-world.ts`).
- `docs/installer-guide.md` — install/update/remove lifecycle of the
  `omp-profile` CLI.

## Schema-aid status (as of OMP v19.4.0, verified 2026-12-01)

- OMP v19.4.0 ships no official JSON/YAML schema for `config.yml` and no
  documented `yaml-language-server` annotation convention; the only JSON
  schema in its tree is MCP-only
  (`packages/coding-agent/src/config/mcp-schema.json`).
- The kit therefore ships its own narrow editor aid:
  `agent/profile-config.schema.json`, referenced from `agent/config.yml`
  via the modeline `# yaml-language-server: $schema=./profile-config.schema.json`.
  It covers the `extensions:` field, deliberately permits other OMP
  settings, and validates the config document only — extension file
  existence and declaration completeness still require the filesystem
  cross-check and the installer's dry-run validation.
- Re-verify at the target version before relying on the absence claim: no
  official schema at v19.4.0 is not proof none exists in a future release.

## Boundaries

Profile authoring researches OMP through the sources above; it never patches
OMP core. A capability OMP does not have is reported as a limitation or an
upstream request, not worked around by modifying the OMP installation.
