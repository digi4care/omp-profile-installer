# Changelog

## [1.1.1] - 2026-12-01

- Add `agent/profile-config.schema.json`, a narrow kit-owned JSON Schema editor aid for the `extensions:` field of `agent/config.yml`, referenced through a `# yaml-language-server: $schema=./profile-config.schema.json` modeline as the config's first line. The schema requires `extensions:` to be an array (write `extensions: []` when shipping no extensions — a kit authoring convention, not an OMP requirement). It is not a complete OMP config schema and validates the config document only; it cannot check that extension files exist or are declared.

## [1.1.0] - 2026-11-30

- Add `agent/config.yml` registering the bundled Hello World extension (`agent/extensions/hello-world.ts`) via a package-relative extension path.

## [1.0.0] - 2026-11-27

- Add the standalone example manifest and general-purpose `agent/RULES.md` overlay.
