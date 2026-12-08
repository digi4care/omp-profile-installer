# Repository Guidelines

## Project Overview

`omp-profile` is a Rust CLI for discovering and installing versioned profile-package overlays into Oh My Pi (OMP) target profiles. Sources may be a standalone package root (`config.yml` plus `agent/`) or an external catalog (`profiles/<slug>/config.yml`). This repository bundles no profile catalog; commands that list or install packages require an explicit `--source`. There is no server component.

## Architecture & Data Flow

`src/main.rs` parses and dispatches CLI commands. The main install path resolves a source in `src/source.rs`, discovers and validates its package in `src/profile.rs`, resolves the OMP target in `src/profiles.rs`, then plans and applies filesystem changes through `src/install.rs`. Update and removal reuse the same ownership and safety boundaries.

`src/state.rs` stores per-install ownership manifests; `src/registry.rs` stores install metadata and serializes mutations with a lock. Manifests, not registry metadata, are authoritative for owned files and config changes. `src/anchored.rs` is the only scoped `unsafe` boundary and provides descriptor-anchored filesystem access. Signed self-update is handled by `src/self_update.rs`.

## Key Directories

- `src/` — CLI, package/source handling, target resolution, filesystem mutation, state, and self-update.
- `src/anchored/tests.rs`, `src/profiles/tests.rs` — focused module-level filesystem and profile tests.
- `tests/` — CLI, installer-contract, and regression integration tests.
- `scripts/` — canonical Rust gate and signed release installer.
- `.github/workflows/` — Rust gates, release automation, and reusable profile-package validation.
- `docs/` — installer and Rust development guidance; `RELEASING.md` documents the signing/release procedure.
- `omp-profile-example/` — example standalone profile package and package-authoring guidance.
- `.beads/` — this repository's Rust Beads tracker data.

## Development Commands

Run the canonical formatting, lint, and test gate in the pinned container:

```sh
scripts/rust-gates.sh
```

Focused installer contract tests:

```sh
cargo test --locked --test installer
```

List a package from an explicit source and dry-run an install:

```sh
cargo run --locked -- list --source <repo-or-path>
cargo run --locked -- install --profile <slug> --source <repo-or-path> \
  --dry-run --agent-dir "$(mktemp -d)/agent"
```

The target directory basename for `--agent-dir` must be `agent`. For a warm-cache dev container:

```sh
docker compose up -d --build
docker compose exec rust ./scripts/rust-gates.sh
docker compose down
```

For release builds, use `cargo build --release --locked --target <target>`; consult `RELEASING.md` before changing release behavior.

## Code Conventions & Common Patterns

- Keep changes small; follow existing Rust module boundaries. Avoid new dependencies or abstractions without a concrete need.
- Return typed `CliError` values and use the path-aware I/O helpers in `src/error.rs`; command handlers capture output for `main` to render rather than printing ad hoc.
- Preserve the output contract: one JSON document on stdout; errors on stderr. Invoke external programs with `std::process::Command` argv, never shell strings.
- Plan before mutation, repeat race-sensitive preflights under the registry lock, recheck live files before replacement, and roll back only changes made by the current operation. Preserve user edits during removal.
- Keep filesystem access fail-closed: route managed-tree operations through `src/anchored.rs`; keep `unsafe` inside its scoped boundary; reject unexpected symlinks and ambiguous state.
- Use deterministic collections/order, atomic writes, and private state permissions. Use the `semver` crate for versions; never parse versions with ad hoc string splitting. Config modes are per-command, not persisted.
- Tests use descriptive `snake_case` names, standard assertions, isolated temporary directories, and controlled HOME/XDG environment. Reuse local test helpers; assert observable success and failure/rollback behavior.
- Profile-package changes require a SemVer bump in that package's `config.yml` and a dated `CHANGELOG.md` entry in the same change. Package versions are independent of the CLI version.
- When creating or publishing a standalone profile repository (the `omp-profile-example/` layout), also complete its GitHub metadata before claiming it done: set the repository Description to a concise summary consistent with the package `config.yml` `description`, and add the `omp-profile` topic plus `omp-profiles` where possible (both preferred). These are GitHub repository settings, not `config.yml` tags; they govern website discoverability, not package validity. If the metadata cannot be set (no access, missing repository, or no suitable tool), report the exact outstanding action instead of claiming completion. Never edit metadata on an unrelated repository. See `omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md`.

## Important Files

- `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` — crate metadata, locked dependencies, and pinned toolchain.
- `src/main.rs` — CLI commands and output contract; `src/install.rs`, `src/remove.rs`, `src/anchored.rs` — mutation and filesystem safety boundaries.
- `scripts/rust-gates.sh` — the shared local/CI quality-gate entry point.
- `.github/workflows/rust-gates.yml` — path-filtered Rust gate; a skipped job is not evidence for that domain.
- `CONTRIBUTING.md`, `docs/installer-guide.md`, `docs/rust-development-guide.md` — contributor, user, and development guidance.
- `RELEASING.md`, `scripts/install-release.sh`, `keys/omp-profile-release-public.pem` — signed release trust chain. Key rotation must update the public PEM and the key embedded in the installer script together.
- `~/projects/opencode-agents/research/` contains a substantial collection of cross-project research notes. Use them as context, not as authoritative evidence of this repository's behavior; verify relevant claims against this checkout.

## Runtime/Tooling Preferences

Rust **1.100.0** is pinned in `rust-toolchain.toml`; use Cargo with `--locked`. The supported development path is Docker/Compose with the pinned Rust image. Release targets are Linux x86_64 (static musl), Intel macOS, and Apple Silicon macOS; Windows is not supported. Remote-source and OMP profile resolution use the external `git` and `omp` tools.

For feature work, use Rust `br` with `.beads/`; do not use Go `bd`. Before implementation, search existing Beads, including closed ones, and reuse a matching record; otherwise create a feature/task Bead with the outcome, acceptance criteria, and dependencies. For multi-slice work, use one parent feature and child tasks where useful—never duplicate tracker records. Discover ready work with `br ready --json` and pass an explicit `--actor` when claiming.

Before claiming or starting a slice, inspect worktrees and branches, relevant prior commits and PRs, merge bases, PR base/head/diff/check status, and dependency state. Do not infer completion from branch names or ancestry. Split work into independently reviewable slices, use the repository's branch convention and correct base, and intentionally stack dependent slices with each PR targeting its correct base. Never commit on `main`; preserve existing work and keep slice commits free of unrelated changes.

After verifying a slice, commit only that slice, push its branch, open or update its PR against the correct base, inspect review and CI, fix actionable findings, re-verify, and update the PR. A feature implementation request authorizes this standard lifecycle through merge once required reviews and checks pass, unless scope is limited to draft, no-push, or no-merge. Never merge with pending or failed gates; do not force-push or delete branches without separate explicit authorization. Close Beads only after acceptance criteria are verified and the PR is merged, recording exact proof in `br close --reason`. If blocked by dependencies, review, checks, conflicts, or missing permission, leave the PR and Bead open and report the blocker.

Use only `bv --robot-*` flags—bare `bv` starts a blocking TUI. Do not auto-run `br sync`; run `br sync --flush-only` only when explicitly preparing a JSONL handoff.

To discover agent-related tracker options, use `br --help | grep -i agents` or `bv --help | grep -i agents`; for `br agents` details, use `br agents --help`. Review the output before acting: `br agents --add/--remove/--update` and `bv --agents-*` can modify `AGENTS.md`; do not run those mutations unless explicitly requested.

## Testing & QA

Tests use Rust's built-in `#[test]` harness: unit tests live beside modules and integration suites are `tests/cli.rs`, `tests/installer.rs`, and `tests/regressions.rs`. Integration tests run the compiled binary with isolated temporary HOME/XDG directories; CLI tests use fake external tools where needed. Keep tests deterministic and isolated; no coverage percentage is enforced.

`scripts/rust-gates.sh` runs `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` in the pinned Rust container. CI invokes the same script but is path-filtered, so a skipped job does not verify the code or behavior in question. Report exact commands and observed results; if a check was not run, say so and give the reason.
