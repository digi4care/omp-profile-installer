# Profile README template

For the normative package contract, see
[PROFILE-PACKAGE-SPEC.md](https://github.com/digi4care/omp-profile-installer/blob/main/omp-profile-example/docs/PROFILE-PACKAGE-SPEC.md)
in the installer repository.

Copy this template to the profile repository root as `README.md`, replacing
every `<...>` placeholder. Keep profile-specific design records in the
repository-root `docs/`. The package files — `config.yml`,
`CHANGELOG.md`, and `agent/` — live at the repository root, which is the
installer source root; pass `--source .` from the root or
`github:OWNER/REPO`. In the installer repository, the authoring kit's demo
manifest exists only at
[`omp-profile-example/profile/config.yml`](https://github.com/digi4care/omp-profile-installer/blob/main/omp-profile-example/profile/config.yml),
a fixture convenience one level down; a standalone repository puts the package
at its root. Link readers to the
[`omp-profile-installer`](https://github.com/digi4care/omp-profile-installer)
repository for the `omp-profile` CLI and its installation instructions.
Keep README concise: it helps a human choose and install the profile and
helps a coding agent orient to its role, boundaries, and source-of-truth files.
Every claim about implemented behavior must be verifiable in the profile's own
source (`config.yml`, `agent/RULES.md`, `agent/config.yml`, `agent/agents/`,
`agent/skills/`). Ground the motivation in the creator's account, not guesses
from the payload, and describe planned behavior as planned. Delete sections
that do not apply rather than leaving placeholders.
Before publishing this profile repository, set its GitHub Description to a
concise, accurate, search-friendly summary that is semantically consistent
with the root `config.yml` `description` but is not copied verbatim from it or
the README excerpt. Naturally include relevant search terms such as Oh My Pi
(OMP), profile, and capabilities the package actually provides; do not stuff
keywords or promise SEO/GEO rankings. Also add the `omp-profile` topic so the
planned profile website can discover it, plus `omp-profiles` where possible
(both topics preferred). These are repository settings, not `config.yml` tags.
If this metadata cannot be set (no access, repository missing, or no suitable
tool), report the exact outstanding action. Never edit metadata on an
unrelated repository.

---

# `<Profile Name>` Profile

<Write a motivation-led opening excerpt explaining why this profile exists,
who it serves, and the profile-specific change or value. Base the motivation
on the creator's answer, not guesses from the payload. This excerpt is separate
from the concise root `config.yml` description and may be longer than the
GitHub Description. Verify capability claims against the profile's actual
files; describe planned behavior as planned, not as already available.>

## Intended use

<Describe who this profile is for, the situations it supports, and the tasks it is designed to help with. Explain what it adds or changes for the people and agents using it. Base the description on the profile's actual files and behavior.>

## Roles

<Who this is for: the human's role (e.g. product owner approving briefs) and
each agent role the profile defines, with a one-line responsibility each.
Derive roles from `agent/agents/` and `agent/RULES.md`, not
aspiration.>

## Routing and coordination

<How work actually flows: which agent receives which kind of task, how
subagents are spawned or bounded (quote real limits such as
`task.maxRecursionDepth` from `agent/config.yml`), and where
decomposition or integration happens. Describe the routing that is
implemented, not an ideal.>

## Approval boundaries

<What the profile may do autonomously and what requires explicit user
approval (scope changes, merges, external side effects, …). Cite the rule or
config that enforces each boundary.>

## Installation

Requires the `omp-profile` CLI (see the installer repository README for
install instructions). Set `PROFILE_SLUG` to the name in `config.yml`,
`PROFILE_SOURCE` to the package source (`.` from this repository root, or
`github:OWNER/REPO`), and `OMP_PROFILE` to the target OMP profile.

```sh
PROFILE_SLUG=your-profile-slug
PROFILE_SOURCE=.
OMP_PROFILE=your-omp-profile

# Preview the planned changes first
omp-profile install --profile "$PROFILE_SLUG" \
  --source "$PROFILE_SOURCE" \
  --target-profile "$OMP_PROFILE" --dry-run

# Install for real
omp-profile install --profile "$PROFILE_SLUG" \
  --source "$PROFILE_SOURCE" \
  --target-profile "$OMP_PROFILE"
```

<Note any profile-specific install considerations: required `--target-profile`,
`--skills-dir`, or follow-up configuration. Omit if none.>

## Updating

After publishing a higher version to the recorded source, check whether the
source has changed, then update the existing installation. `status` reports
source freshness, not whether the package version is higher; verify the
version declared in the source `config.yml`.

```sh
omp-profile status --install-id <install-id>
omp-profile update --install-id <install-id> --version <new-version>
```

The update uses the source recorded for the existing installation by default.
`--version` asserts the exact package version to install. The installer refuses
older versions and updates the existing installation; it does not create a
new installation.

## For AI agents

Install the `omp-profile` CLI using the [installer instructions](https://github.com/digi4care/omp-profile-installer), then follow the Installation and Updating sections above. Use the source and target profile specified by the user. For updates, identify the correct existing install ID with `omp-profile profiles list`; ask the user if it’s unclear. Preview installs with `--dry-run`, and install or update only when requested.

## Versioning

This profile follows [Semantic Versioning](https://semver.org): every change
to its payload or metadata bumps `version` in `config.yml` and is
recorded in the one [`CHANGELOG.md`](CHANGELOG.md) beside the
manifest. These versions are independent of the `omp-profile` CLI's own
releases. Use `omp-profile update --install-id <install-id> --version X.Y.Z`
to assert the exact version an update installs.

## Limits

<Known boundaries: what the profile deliberately does not do, unverified
behavior, and constraints agents must respect. Honest limits here prevent
misuse; an empty "Limits" section on a non-trivial profile is a smell.>

## Source of truth

| File | Contents |
|---|---|
| [`config.yml`](config.yml) | Package manifest: `name`, `version`, `description`, `installable: true` |
| [`CHANGELOG.md`](CHANGELOG.md) | Package version history; one dated entry per `version` bump |
| `agent/RULES.md` | Top-level orchestration policy |
| `agent/config.yml` | Task and model-role overlay installed into the target profile (distinct from the root package manifest); relative `extensions:` paths resolve against the package `agent/` directory; its first line carries the `# yaml-language-server: $schema=./profile-config.schema.json` modeline when the schema aid is shipped |
| `agent/profile-config.schema.json` | Kit-owned JSON Schema editor aid for the `extensions:` field of `agent/config.yml` (which requires an `extensions:` array — write `extensions: []` when the profile ships none; a kit convention, not an OMP requirement); deliberately not a complete OMP config schema, and it cannot verify that extension files exist or are declared — that requires the payload cross-check and installer dry run |
| `agent/agents/` | Agent definitions |
| `agent/skills/` | Charter skills (if present) |

When adapting this template for a catalog package under `profiles/<name>/`,
use paths relative to that package directory and remove rows for files that
do not exist. For a standalone profile, paths are relative to the repository
root.

## Docs

A profile's design records and decision documents belong in the root `docs/`
directory of that profile's repository. These tracked documents are outside
the installed `agent/` payload. Do not put profile-specific
documentation in the installer's shared `docs/` directory.

Shared project guidance lives under this installer's root `docs/`. Add a
repository-relative link to a specific shared file only when that target
exists in the repository.
