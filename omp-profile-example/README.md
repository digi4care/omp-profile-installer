# Create an installer-compatible OMP profile

This kit helps a person or AI produce a standalone profile package for the [`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer), which installs profiles with the `omp-profile` command. Follow the specification for package requirements; this page explains the workflow.

## Sources of truth

1. [`docs/PROFILE-PACKAGE-SPEC.md`](docs/PROFILE-PACKAGE-SPEC.md) is normative. It defines the package layout, manifest, payload, versioning, and validation requirements.
2. [`docs/PROFILE-README-TEMPLATE.md`](docs/PROFILE-README-TEMPLATE.md) is the starting point for the profile's user-facing README.
3. [`profile/`](profile/) is the kit's internal demo package: it contains `config.yml`, `CHANGELOG.md`, and `agent/`. Pass this directory as `--source` to try the kit; the example manifest exists only at [`profile/config.yml`](profile/config.yml). The demo payload includes an `agent/config.yml` that registers the bundled Hello World extension (`agent/extensions/hello-world.ts`) through a package-relative extension path — see the [specification's extension section](docs/PROFILE-PACKAGE-SPEC.md#extension-paths-in-agentconfigyml) for how relative entries are validated and resolved.
4. [`profile/CHANGELOG.md`](profile/CHANGELOG.md) is the one package changelog, beside the manifest. Copying the `profile/` contents carries it with the package.

The example repository root is `omp-profile-example/`; it holds this human-facing README and `docs/`. Its `profile/` child is only a fixture convenience so the kit can carry a complete demo package inside the installer repository. A standalone profile repository is different: `config.yml`, `CHANGELOG.md`, and `agent/` live at the repository root — the layout `github:OWNER/REPO` source resolution reads — next to the human-facing `README.md` and `docs/`.

If this page and the specification conflict, follow the specification.

## Define the profile before writing it

Agree on the profile's purpose, intended users, tasks, behavior, extra instructions, required tools or configuration, prerequisites, limitations, and explicit non-goals. Do not infer permissions, integrations, or behavior that the owner has not approved.

## Human workflow

1. Read the specification and inspect the example package.
2. Copy the *contents* of `profile/` into the root of the new profile repository, so `config.yml`, `CHANGELOG.md`, and `agent/` sit at the repository root. That root-level layout is what `github:OWNER/REPO` source resolution reads; keep the human-facing `README.md` and profile-specific design records at the repository root and in its `docs/` as well — only `agent/` is installed.
3. Replace the example slug, description, rules, and README content with the approved profile requirements. The README must explain what the profile does, what instructions it adds, prerequisites, limits, and how to install or use it. Link to the [installer repository](https://github.com/digi4care/omp-profile-installer) so readers can find the installer.
4. Only files under `agent/` are installed.
5. Validate the assembled package, then commit and publish the manifest, payload, repository-root README, and `CHANGELOG.md` together. Also set the repository's Description and GitHub topics as the specification's [GitHub repository metadata and discoverability](docs/PROFILE-PACKAGE-SPEC.md#github-repository-metadata-and-discoverability) section requires — that metadata lives on the repository itself, not in `config.yml`.

## AI-assisted workflow

> Use the repository-local skill `omp-profile-authoring`
> (`.agents/skills/omp-profile-authoring/SKILL.md`). It is the single entry
> point for authoring a new standalone Oh My Pi (OMP) profile package or
> changing an existing one; it routes internally between its scaffolding
> reference (package and repository structure) and its development reference
> (researching OMP capabilities and designing or changing profile behavior).
>
> Read the [package specification](docs/PROFILE-PACKAGE-SPEC.md) and
> [README template](docs/PROFILE-README-TEMPLATE.md) first and follow the
> specification exactly; the example package is a structural fixture. Ask
> about missing users, tasks, behavior, tools, prerequisites, boundaries, or
> non-goals; do not invent them. This prompt explicitly requests profile
> creation, but do not install into a live OMP profile or commit, push, or
> publish unless explicitly requested. Validate as the skill directs and
> report assumptions, changed files, and exact checks.

## Versioning and updates

Version every package change — payload or metadata — with a SemVer bump in the repository-root `config.yml` and a dated entry under that version in the single `CHANGELOG.md` beside the manifest; the specification's [Versioning](docs/PROFILE-PACKAGE-SPEC.md#versioning) section defines the major/minor/patch rules and the package-version independence from installer releases. `status --install-id <id>` reports whether the recorded source has moved on; `update --install-id <id>` reapplies an existing install from its recorded source and is a no-op when current. See the installer's [`update` guide](../docs/installer-guide.md).

## Validate the package

Run these from the profile repository root; the root is the installer source
root, containing `config.yml`, `CHANGELOG.md`, and `agent/`:

```sh
PROFILE_SLUG=your-profile-slug
PROFILE_TMP=$(mktemp -d)
trap 'rm -rf "$PROFILE_TMP"' EXIT
omp-profile list --source .
omp-profile install --profile "$PROFILE_SLUG" --source . \
  --dry-run --agent-dir "$PROFILE_TMP/agent"
```

The install command above is a validation preview only: `--dry-run` changes
no profile state. It does create a temporary target directory, which the
`trap` above removes when the shell exits — the directory is not discarded
automatically without that cleanup. This is not an installation command; do
not turn it into one by removing `--dry-run`, since a real install must
target a persistent profile rather than a temporary directory.

To validate the kit's own demo package instead, run the same commands from
`omp-profile-example/` with `--source ./profile` (or from the installer
checkout root with `--source ./omp-profile-example/profile`); that nested
`profile/` layout is a fixture convenience, not the standalone layout.

Inspect the listed name, version, and description, then review the dry-run file set before installing. Profile repositories are not Rust crates: do not run the installer's Rust tests, Clippy, or formatting gates for profile changes. The shared profile workflow uses the installer CLI for package smoke checks; Rust quality gates belong to changes in the installer repository.
Git hooks are optional local conveniences, not required policy; CI remains the shared gate.
