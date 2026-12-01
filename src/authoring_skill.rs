//! `install --authoring-skill`: install the repository-bundled
//! `omp-profile-authoring` skill into a project or global skills root.
//!
//! Unlike a profile-package install this mode is stateless: it resolves
//! no source, touches no registry, manifest, or profile state, and needs
//! no network — the skill payload travels inside the binary as
//! compile-time-embedded bytes of the six repository files, so the
//! installed files always match the signed binary's own version.
//!
//! Safety model (shared with profile installs): every read, probe, and
//! write goes through the descriptor-anchored filesystem layer pinned at
//! the scope root, so a symlink anywhere in the target path fails closed
//! instead of being followed. The whole plan is validated before the
//! first write — a byte-different pre-existing file, a non-file entry,
//! or a symlinked component refuses the entire install without touching
//! anything; a byte-identical file is an idempotent no-op.

use std::path::{Path, PathBuf};

use crate::anchored::{EntryKind, RootFd, StrictRoot};
use crate::error::{CliError, io_err};

/// Target directory (relative to the scope root) receiving the payload.
const SKILL_DIR: &str = ".agents/skills/omp-profile-authoring";

/// The bundled skill payload: repository-relative file names and their
/// bytes, embedded at compile time so the installed skill always matches
/// the running binary. Paths are relative to this source file.
const PAYLOAD: [(&str, &[u8]); 6] = [
    (
        "SKILL.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/SKILL.md"),
    ),
    (
        "references/development.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/references/development.md"),
    ),
    (
        "references/map.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/references/map.md"),
    ),
    (
        "references/omp-source-map.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/references/omp-source-map.md"),
    ),
    (
        "references/scaffolding.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/references/scaffolding.md"),
    ),
    (
        "references/shared-rules.md",
        include_bytes!("../.agents/skills/omp-profile-authoring/references/shared-rules.md"),
    ),
];

/// Where `--authoring-skill` installs the bundled skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Scope {
    /// Nearest Git repository root at or above the current directory
    /// (`.git` may be a directory or a worktree gitdir file)
    Project,
    /// The user's home directory (`$HOME`), shared with OMP and
    /// compatible tools across projects
    Global,
}

impl Scope {
    fn flag_value(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }
}

/// Per-file install decision made during planning.
enum Action {
    /// Absent (or raced away): write the embedded bytes.
    Write,
    /// Byte-identical file already present: idempotent no-op.
    Unchanged,
}

/// The nearest ancestor of the current directory containing a `.git`
/// entry. `.git` may be a directory (plain clone) or a regular file
/// (worktree/submodule gitdir pointer), so any entry kind counts;
/// `symlink_metadata` classifies without following a planted link.
fn project_root() -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(|err| io_err(Path::new("."), err))?;
    for candidate in cwd.ancestors() {
        if std::fs::symlink_metadata(candidate.join(".git")).is_ok() {
            return Ok(candidate.to_path_buf());
        }
    }
    Err(CliError::Profile(format!(
        "cannot resolve --scope project: no '.git' entry at or above '{}'; \
         run inside a Git repository or use --scope global",
        cwd.display()
    )))
}

/// The `$HOME` directory, refused when unset or empty.
fn global_root() -> Result<PathBuf, CliError> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home)),
        _ => Err(CliError::Profile(
            "cannot resolve --scope global: HOME is not set".to_string(),
        )),
    }
}

/// Run the authoring-skill install mode. Stateless: no source resolution,
/// no registry or manifest access; `--dry-run` prints the plan and writes
/// nothing.
pub(crate) fn run(scope: Scope, dry_run: bool, json: bool) -> Result<i32, CliError> {
    let root = match scope {
        Scope::Project => project_root()?,
        Scope::Global => global_root()?,
    };
    // Pin the scope root with the no-symlink policy shared by the skills
    // roots of profile installs: every later probe and write is
    // descriptor-relative, so a link swapped into the target path fails
    // closed instead of redirecting the install.
    let pin = match RootFd::open_strict_root(&root).map_err(|err| io_err(&root, err))? {
        StrictRoot::Pinned(pin) => pin,
        StrictRoot::Absent => {
            return Err(CliError::Profile(format!(
                "refusing to continue: the authoring-skill root '{}' does not exist",
                root.display()
            )));
        }
        StrictRoot::Symlink => {
            return Err(CliError::Profile(format!(
                "refusing to continue: the authoring-skill root '{}' (or a parent \
                 directory) is a symlink",
                root.display()
            )));
        }
    };

    // Plan every file before the first write: a symlinked component, a
    // byte-different file, or a non-file entry anywhere refuses the whole
    // install with the filesystem untouched.
    let mut refusals: Vec<String> = Vec::new();
    let mut plan: Vec<(&'static str, &'static [u8], Action)> = Vec::new();
    for (rel, bytes) in PAYLOAD {
        let path = format!("{SKILL_DIR}/{rel}");
        let target = root.join(&path);
        if pin
            .has_symlink_component(&path)
            .map_err(|err| io_err(&target, err))?
        {
            refusals.push(format!(
                "{path} (or a parent directory) is a symlink; refusing to touch it"
            ));
            continue;
        }
        match pin.kind(&path).map_err(|err| io_err(&target, err))? {
            Some(EntryKind::File) => {
                let existing = pin.read_file(&path).map_err(|err| io_err(&target, err))?;
                match existing {
                    Some(existing) if existing == bytes => {
                        plan.push((rel, bytes, Action::Unchanged));
                    }
                    Some(_) => {
                        refusals.push(format!(
                            "{path} already exists with different content; \
                             refusing to overwrite it"
                        ));
                    }
                    // Deleted between the probe and the read: install it.
                    None => plan.push((rel, bytes, Action::Write)),
                }
            }
            Some(_) => {
                refusals.push(format!(
                    "{path} already exists and is not a regular file; \
                     refusing to replace it"
                ));
            }
            None => plan.push((rel, bytes, Action::Write)),
        }
    }
    if !refusals.is_empty() {
        return Err(CliError::Usage(format!(
            "refusing to install the authoring skill:\n  - {}",
            refusals.join("\n  - ")
        )));
    }

    let target_dir = root.join(SKILL_DIR);
    let mut out = vec![
        format!("install --authoring-skill --scope {}", scope.flag_value()),
        format!("target: {}", target_dir.display()),
    ];
    let mut written = 0usize;
    let mut unchanged = 0usize;
    for (rel, bytes, action) in &plan {
        let path = format!("{SKILL_DIR}/{rel}");
        match action {
            Action::Unchanged => {
                unchanged += 1;
                out.push(format!("unchanged {path}"));
            }
            Action::Write if dry_run => {
                out.push(format!("would write {path}"));
            }
            Action::Write => {
                pin.write_atomic(&path, bytes, None)
                    .map_err(|err| io_err(&root.join(&path), err))?;
                written += 1;
                out.push(format!("wrote {path}"));
            }
        }
    }
    if dry_run {
        out.push(format!(
            "dry-run: no changes made ({} file(s) would be written, {unchanged} unchanged)",
            plan.len() - unchanged
        ));
    } else {
        out.push(format!(
            "installed the omp-profile-authoring skill into {} ({written} written, \
             {unchanged} unchanged)",
            target_dir.display()
        ));
    }
    crate::finish("install", json, out, 0)
}
