# OMP Profile Example

## What it does

This is a minimal, general-purpose OMP instruction overlay that demonstrates an installable profile package. The installer copies `agent/RULES.md`; it does not add a domain-specific persona, skills, tools, or an agent configuration file.

## Installer

To install this package into an OMP target profile, use [`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer), which provides the `omp-profile` command. Follow its README for installation instructions.

The rules tell an agent to follow repository instructions, stay within the user's requested scope, and verify completed work with relevant focused checks.

## Package contents

- `config.yml` identifies the package as `omp-profile-example` version `1.0.0`.
- `agent/RULES.md` contains the example behavior installed into the target profile.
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

For a new profile package, change the package slug, description, and version in `config.yml`; replace `agent/RULES.md` with the package's actual instructions; and add a dated version entry to `CHANGELOG.md` beside `config.yml`. Keep profile-specific design records in the profile repository's own `docs/` directory, outside the installed `agent/` payload.

The profile website still needs to be built. Once available, it will use the GitHub topic `omp-profile` to discover repositories. Adding this topic is optional: the package remains valid without it, but the website will not find or list that repository through its topic search. The additional topic `omp-profiles` may also be used. These are GitHub repository topics, not `config.yml` tags.
