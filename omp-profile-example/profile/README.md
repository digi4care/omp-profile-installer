# OMP Profile Example

## What it does

This is a minimal, general-purpose OMP instruction overlay that demonstrates an installable profile package. The installer copies `agent/RULES.md` and installs the package's `agent/config.yml`, which registers the bundled Hello World extension (`agent/extensions/hello-world.ts`) through a package-relative extension path. It does not add a domain-specific persona, skills, or tools.

The extension path in `agent/config.yml` is relative to the package's `agent/` directory (`./extensions/hello-world.ts`). The installer validates it before any mutation and resolves it to the absolute path of the copied file under the selected target profile's agent directory, so the installed config works regardless of where the profile is installed. Only the selected named profile's config is changed; the global config and other named profiles are never touched. If you install over a pre-existing or user-edited active config, the default candidate mode still registers the resolved extension entry directly in your active config — the one deliberate exception to leaving a user-owned config untouched — so the extension is active immediately, with no merge step required. Any non-extension keys in a package config are published as `config.yml.new` beside the active config for manual reconciliation; this package ships none, so there is nothing further to merge. A later update withdraws the entry if a new package version stops declaring it, and removing the install withdraws it as well; extension entries you added yourself are left alone.

## Installer

To install this package into an OMP target profile, use [`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer), which provides the `omp-profile` command. Follow its README for installation instructions.

The rules tell an agent to follow repository instructions, stay within the user's requested scope, and verify completed work with relevant focused checks.

## Package contents

- `config.yml` identifies the package as `omp-profile-example` version `1.1.1`.
- `agent/RULES.md` contains the example behavior installed into the target profile.
- `agent/config.yml` is the OMP config overlay installed into the target profile; its `extensions:` entry `./extensions/hello-world.ts` is relative to the package `agent/` directory and resolves to the absolute path of the installed file. Its first line references the bundled schema aid through the modeline `# yaml-language-server: $schema=./profile-config.schema.json`.
- `agent/profile-config.schema.json` is a narrow, kit-owned JSON Schema editor aid for the `extensions:` field of `agent/config.yml`. It is not a complete OMP config schema — it deliberately permits the other OMP settings it does not describe — and it cannot verify that extension files exist or are declared; that file-to-config check is the author's cross-check plus the installer's pre-mutation validation.
- `agent/extensions/hello-world.ts` is the bundled Hello World extension that the config entry registers.
- `CHANGELOG.md` sits beside `config.yml` in this directory and holds the package history; it is already part of the complete package, so no separate changelog copy or assembly step is required.

## Preview installation (validation only)

From the installer repository root, list the package and run a dry run to validate it before installing:

```sh
PROFILE_TMP=$(mktemp -d)
trap 'rm -rf "$PROFILE_TMP"' EXIT
omp-profile list --source ./omp-profile-example/profile
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --dry-run --agent-dir "$PROFILE_TMP/agent"
```

This command is a validation check only: it changes no profile state, and its `--agent-dir` points at a temporary directory that the `trap` above removes when the shell exits. Review the reported file set to confirm the package resolves and plans correctly; do not treat this command as an installation.

## Install the package into an OMP target profile

To install for real, target a persistent OMP target profile instead of a temporary directory. A named profile keeps the example isolated from your other profiles:

```sh
omp-profile install --profile omp-profile-example \
  --source ./omp-profile-example/profile \
  --target-profile example
omp --profile example
```

Omit `--target-profile example` to install into your currently active profile instead (the directory reported by `omp config path`).

## Adapting this package

For a new profile package, change the package slug, description, and version in `config.yml`; replace `agent/RULES.md` with the package's actual instructions; and add a dated version entry to `CHANGELOG.md` beside `config.yml`. Keep profile-specific design records in the profile repository's own `docs/` directory, outside the installed `agent/` payload. If the package ships extension files, declare every intended entrypoint under `extensions:` in `agent/config.yml`. Before any mutation, the installer preflights the canonical `agent/extensions/` directory for the entrypoints OMP itself discovers and fails the command on any that no `extensions:` entry declares; extension files outside that directory — elsewhere in `agent/` or at absolute external paths — cannot be checked automatically, so cross-check those against `extensions:` manually when assembling or reviewing the package. The specification's [extension section](../docs/PROFILE-PACKAGE-SPEC.md#extension-paths-in-agentconfigyml) defines the exact discovery scope.

Before publishing the adapted repository, set its Description and GitHub topics as the specification's [GitHub repository metadata and discoverability](../docs/PROFILE-PACKAGE-SPEC.md#github-repository-metadata-and-discoverability) section requires — that metadata lives on the repository itself, not in `config.yml`.
