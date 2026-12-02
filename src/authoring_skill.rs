//! `install --authoring-skill`: install the repository-backed
//! `omp-profiles-skill` into a project or global skills root.
//!
//! Unlike a profile-package install this mode is stateless: it touches
//! no registry, manifest, or profile state. The payload comes from the
//! canonical installer repository (`github:digi4care/omp-profile-installer`):
//! the remote's default HEAD is resolved to one pinned commit and
//! shallow-checked out into a temporary snapshot (removed when the
//! install finishes), and the skill tree `.agents/skills/omp-profiles-skill/`
//! — its `VERSION` file plus every regular file beneath it — is
//! collected from that snapshot. No skill bytes are embedded in the
//! binary, so the installed skill always matches the repository's
//! versioned payload.
//!
//! Safety model (shared with profile installs): every target read,
//! probe, and write goes through the descriptor-anchored filesystem
//! layer pinned at the scope root, so a symlink anywhere in the target
//! path fails closed instead of being followed. The full payload is
//! fetched, read, and validated — regular files only, no symlinks or
//! special entries, safe relative paths, a parseable semantic `VERSION`
//! — before the first target write, so a fetch or validation failure
//! leaves the target untouched. The whole plan is validated before the
//! first write as well: a byte-different pre-existing file, a non-file
//! entry, or a symlinked component refuses the entire install without
//! touching anything; a byte-identical file is an idempotent no-op.
//!
//! Versioned updates: every install writes a manifest
//! (`.omp-profile-installer.json`) recording the installed version and a
//! SHA-256 per payload file. A later install compares the recorded
//! version with the remote payload's: a newer installed version refuses
//! as a downgrade before anything is touched, an equal version is a
//! verified no-op (local drift or same-version remote content drift
//! refuses without writing), and an older version updates in place —
//! but only when every managed file still matches its recorded hash.
//! Modified or missing managed files, symlinks, an invalid manifest, or
//! an untracked file conflicting with a new payload path all refuse the
//! update with the whole target tree untouched. The update itself is
//! transactional: payload writes, obsolete-file removals, and the
//! manifest write are journaled, and a failure in any phase — including
//! the final quarantine cleanup — rolls every earlier change back
//! without clobbering concurrent edits (a file changed again after this
//! run wrote it is preserved and reported, never overwritten). Obsolete
//! managed files are never unlinked in place: each is atomically
//! renamed into an anchored, same-filesystem quarantine inside the
//! skill directory and its moved bytes are verified against the
//! recorded hash before deletion — a file modified after the preflight
//! is moved straight back, never over a concurrently recreated
//! original, and the update refuses. Unrelated untracked files are
//! preserved. A target directory without a manifest
//! is adopted only when its complete regular-file set is byte-identical
//! to the current payload; otherwise it is refused as unmanaged.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use sha2::Digest;

use crate::anchored::{EntryKind, RootFd, StrictRoot};
use crate::error::{CliError, io_err};

/// Canonical repository carrying the versioned skill payload.
const SKILL_SOURCE: &str = "github:digi4care/omp-profile-installer";

/// Skill payload directory inside the source repository, and the target
/// directory (relative to the scope root) receiving it.
const SKILL_DIR: &str = ".agents/skills/omp-profiles-skill";

/// Installer manifest written alongside the payload files: the skill's
/// semantic version and a SHA-256 per installed payload file, so later
/// installs can tell an untouched install from local edits.
const MANIFEST_FILE: &str = ".omp-profile-installer.json";

/// Prefix of the per-run quarantine directory inside the skill
/// directory: during an update, obsolete managed files are atomically
/// renamed into it and their moved bytes verified against the recorded
/// hash before they are deleted.
const QUARANTINE_PREFIX: &str = ".omp-profile-installer.quarantine-";

/// Where `--authoring-skill` installs the skill.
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
    /// Absent (or raced away): write the payload bytes.
    Write,
    /// Byte-identical file already present: idempotent no-op.
    Unchanged,
}

/// The validated remote payload: the skill's semantic version and every
/// payload file (path relative to `SKILL_DIR`, bytes), sorted by path.
struct Payload {
    version: semver::Version,
    files: Vec<(String, Vec<u8>)>,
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

/// Lowercase hex SHA-256 of `bytes`, matching the digest formatting used
/// for profile overlay digests.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = sha2::Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        hex.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap());
    }
    hex
}

/// Recursively collect the regular files beneath `dir` into `files`,
/// each keyed by its `/`-joined relative path. Symlinks and special
/// entries are refused outright (never followed), and every relative
/// path must pass [`crate::fsx::safe_rel`], so nothing can escape the
/// skill directory. Non-UTF-8 names are refused rather than lossily
/// rewritten into a different target name.
fn collect_files(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), CliError> {
    let mut entries = std::fs::read_dir(dir)
        .and_then(|read_dir| read_dir.collect::<Result<Vec<_>, _>>())
        .map_err(|err| io_err(dir, err))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().into_string().map_err(|name| {
            CliError::Profile(format!(
                "refusing the remote skill payload: entry name '{}' in '{}' is not UTF-8",
                name.to_string_lossy(),
                dir.display()
            ))
        })?;
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|err| io_err(&path, err))?;
        let kind = metadata.file_type();
        if kind.is_symlink() {
            return Err(CliError::Profile(format!(
                "refusing the remote skill payload: '{rel}' is a symlink"
            )));
        }
        if kind.is_dir() {
            collect_files(&path, &rel, files)?;
        } else if kind.is_file() {
            if !crate::fsx::safe_rel(&rel) {
                return Err(CliError::Profile(format!(
                    "refusing the remote skill payload: '{rel}' is not a safe relative path"
                )));
            }
            let bytes = std::fs::read(&path).map_err(|err| io_err(&path, err))?;
            files.push((rel, bytes));
        } else {
            return Err(CliError::Profile(format!(
                "refusing the remote skill payload: '{rel}' is not a regular file"
            )));
        }
    }
    Ok(())
}

/// Read and validate the skill payload from the pinned repository
/// snapshot at `snapshot`: the `SKILL_DIR` tree must exist and contain
/// only regular files, and its `VERSION` file must hold a parseable
/// semantic version.
fn read_payload(snapshot: &Path) -> Result<Payload, CliError> {
    // Validate every component of SKILL_DIR beneath the snapshot as a
    // real, non-symlink directory before reading anything below it. A
    // git checkout materializes committed symlinks, and path resolution
    // silently follows symlinks in intermediate components, so checking
    // only the final entry would let a symlinked parent redirect the
    // payload read outside the pinned snapshot.
    let mut dir = snapshot.to_path_buf();
    let mut rel = String::new();
    for component in SKILL_DIR.split('/') {
        dir.push(component);
        if !rel.is_empty() {
            rel.push('/');
        }
        rel.push_str(component);
        let metadata = std::fs::symlink_metadata(&dir).map_err(|err| {
            CliError::Profile(format!(
                "the pinned snapshot of '{SKILL_SOURCE}' has no readable \
                 '{SKILL_DIR}' directory: {err}"
            ))
        })?;
        let kind = metadata.file_type();
        if kind.is_symlink() {
            return Err(CliError::Profile(format!(
                "the pinned snapshot of '{SKILL_SOURCE}' has a '{rel}' entry \
                 that is a symlink; refusing to read the payload through a \
                 link that could escape the pinned snapshot"
            )));
        }
        if !kind.is_dir() {
            return Err(CliError::Profile(format!(
                "the pinned snapshot of '{SKILL_SOURCE}' has a '{SKILL_DIR}' entry \
                 that is not a real directory"
            )));
        }
    }
    let mut files = Vec::new();
    collect_files(&dir, "", &mut files)?;
    if files.is_empty() {
        return Err(CliError::Profile(format!(
            "the pinned snapshot of '{SKILL_SOURCE}' has an empty '{SKILL_DIR}' payload"
        )));
    }
    // The installer's manifest path is reserved: the exact name is
    // dropped by the caller, and no payload file may live beneath it.
    let reserved = format!("{MANIFEST_FILE}/");
    if let Some((rel, _)) = files.iter().find(|(rel, _)| rel.starts_with(&reserved)) {
        return Err(CliError::Profile(format!(
            "refusing the remote skill payload: '{rel}' lies beneath the \
             reserved '{MANIFEST_FILE}' manifest path"
        )));
    }
    let version_bytes = files
        .iter()
        .find(|(rel, _)| rel == "VERSION")
        .map(|(_, bytes)| bytes)
        .ok_or_else(|| {
            CliError::Profile(format!(
                "the pinned snapshot of '{SKILL_SOURCE}' has no '{SKILL_DIR}/VERSION' file"
            ))
        })?;
    let raw = std::str::from_utf8(version_bytes).map_err(|_| {
        CliError::Profile("the remote skill VERSION file is not valid UTF-8".to_string())
    })?;
    let version = semver::Version::parse(raw.trim()).map_err(|err| {
        CliError::Profile(format!(
            "the remote skill VERSION '{}' is not a semantic version: {err}",
            raw.trim()
        ))
    })?;
    Ok(Payload { version, files })
}

/// Serialize the install manifest: the skill version plus a SHA-256 per
/// payload file, keyed by relative path in sorted order so identical
/// payloads always produce byte-identical manifests.
fn manifest_bytes(version: &semver::Version, files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let hashes: BTreeMap<&str, String> = files
        .iter()
        .map(|(rel, bytes)| (rel.as_str(), sha256_hex(bytes)))
        .collect();
    let manifest = serde_json::json!({
        "version": version.to_string(),
        "files": hashes,
    });
    let mut bytes =
        serde_json::to_vec_pretty(&manifest).expect("serializing the skill manifest cannot fail");
    bytes.push(b'\n');
    bytes
}

/// The installer manifest recorded next to a managed install: the
/// installed skill version and the SHA-256 of every managed payload
/// file, keyed by relative path.
struct InstalledManifest {
    version: semver::Version,
    files: BTreeMap<String, String>,
}

/// Parse and validate the manifest bytes recorded by an earlier install:
/// a JSON object with a semantic `version` and a `files` map from safe
/// relative payload paths to lowercase hex SHA-256 digests. Anything
/// else is refused — an unreadable manifest must never be silently
/// reinterpreted as an unmanaged target.
fn parse_installed_manifest(bytes: &[u8]) -> Result<InstalledManifest, CliError> {
    let invalid = |reason: &str| {
        CliError::Usage(format!(
            "refusing to touch the authoring skill: the installed manifest \
             '{SKILL_DIR}/{MANIFEST_FILE}' is invalid: {reason}"
        ))
    };
    let doc: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|err| invalid(&format!("not valid JSON ({err})")))?;
    let version_raw = doc
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| invalid("missing the 'version' string"))?;
    let version = semver::Version::parse(version_raw).map_err(|err| {
        invalid(&format!(
            "'version' '{version_raw}' is not a semantic version ({err})"
        ))
    })?;
    let files_doc = doc
        .get("files")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| invalid("missing the 'files' object"))?;
    let mut files = BTreeMap::new();
    for (rel, digest) in files_doc {
        if rel == MANIFEST_FILE || !crate::fsx::safe_rel(rel) {
            return Err(invalid(&format!("'{rel}' is not a safe payload path")));
        }
        let digest = digest
            .as_str()
            .ok_or_else(|| invalid(&format!("the digest for '{rel}' is not a string")))?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(invalid(&format!(
                "the digest for '{rel}' is not a lowercase hex SHA-256"
            )));
        }
        files.insert(rel.clone(), digest.to_string());
    }
    Ok(InstalledManifest { version, files })
}

/// Recursively collect the regular files currently installed beneath the
/// target skill directory into `files`, keyed by `/`-joined relative
/// path, reading every byte through the pinned descriptor. Symlinks and
/// special entries anywhere in the tree are refused outright (never
/// followed), and entry names must be UTF-8 safe relative paths.
fn collect_target_files(
    pin: &RootFd,
    dir_rel: &str,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), CliError> {
    let mut entries = pin
        .list(dir_rel)
        .map_err(|err| io_err(Path::new(dir_rel), err))?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, kind) in entries {
        let name = name.into_string().map_err(|name| {
            CliError::Profile(format!(
                "refusing to touch the authoring skill: entry name '{}' in \
                 '{dir_rel}' is not UTF-8",
                name.to_string_lossy()
            ))
        })?;
        let child = format!("{dir_rel}/{name}");
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        match kind {
            EntryKind::Directory => collect_target_files(pin, &child, &rel, files)?,
            EntryKind::File => {
                if !crate::fsx::safe_rel(&rel) {
                    return Err(CliError::Profile(format!(
                        "refusing to touch the authoring skill: '{rel}' is not \
                         a safe relative path"
                    )));
                }
                let bytes = pin
                    .read_file(&child)
                    .map_err(|err| io_err(Path::new(&child), err))?
                    .ok_or_else(|| {
                        CliError::Profile(format!(
                            "refusing to touch the authoring skill: '{child}' \
                             vanished while reading it"
                        ))
                    })?;
                files.insert(rel, bytes);
            }
            EntryKind::Symlink => {
                return Err(CliError::Profile(format!(
                    "refusing to touch the authoring skill: '{child}' is a symlink"
                )));
            }
            EntryKind::Other => {
                return Err(CliError::Profile(format!(
                    "refusing to touch the authoring skill: '{child}' is not a \
                     regular file"
                )));
            }
        }
    }
    Ok(())
}

/// Run the authoring-skill install mode. Stateless: no registry, manifest,
/// or profile state is read or written; `--dry-run` prints the plan and
/// writes nothing.
pub(crate) fn run(scope: Scope, dry_run: bool, json: bool) -> Result<i32, CliError> {
    let root = match scope {
        Scope::Project => project_root()?,
        Scope::Global => global_root()?,
    };
    run_at(&root, scope, dry_run, json)
}

/// The install itself against an already-resolved scope root. Split from
/// `run` (pure extraction, no behavior change) so the `cfg(test)`-only unit
/// tests in `authoring_skill_update_tests.rs` can drive the exact
/// production update path with an explicit root — no cwd or HOME
/// manipulation — via `super::run_at(root, scope, dry_run, json)`.
fn run_at(root: &Path, scope: Scope, dry_run: bool, json: bool) -> Result<i32, CliError> {
    // Fetch and validate the full remote payload before the target is
    // touched: the remote's default HEAD is pinned to one commit and
    // shallow-checked out into a temporary snapshot that `checkout`
    // removes on drop, so a fetch or validation failure leaves the
    // target filesystem exactly as it was.
    let checkout = crate::source::resolve(SKILL_SOURCE, None, None)?;
    let payload = read_payload(&checkout.root)?;
    let version = payload.version;
    let mut files = payload.files;
    // The installer's own manifest is authoritative: a payload file
    // carrying its name is neither installed nor hashed.
    files.retain(|(rel, _)| rel != MANIFEST_FILE);
    let manifest = manifest_bytes(&version, &files);

    // Pin the scope root with the no-symlink policy shared by the skills
    // roots of profile installs: every later probe and write is
    // descriptor-relative, so a link swapped into the target path fails
    // closed instead of redirecting the install.
    let pin = match RootFd::open_strict_root(root).map_err(|err| io_err(root, err))? {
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

    // Classify the target before planning: the skill directory itself
    // must be absent (fresh install) or a real directory, never a
    // symlink or any other entry.
    let target_dir = root.join(SKILL_DIR);
    if pin
        .has_symlink_component(SKILL_DIR)
        .map_err(|err| io_err(&target_dir, err))?
    {
        return Err(CliError::Usage(format!(
            "refusing to install the authoring skill: {SKILL_DIR} (or a parent \
             directory) is a symlink; refusing to touch it"
        )));
    }
    let dir_kind = pin
        .kind(SKILL_DIR)
        .map_err(|err| io_err(&target_dir, err))?;
    if let Some(kind) = dir_kind
        && kind != EntryKind::Directory
    {
        return Err(CliError::Usage(format!(
            "refusing to install the authoring skill: {SKILL_DIR} already \
             exists and is not a real directory; refusing to replace it"
        )));
    }

    // A manifest marks a managed install. Anything other than a regular
    // file at the manifest path refuses rather than being silently
    // reinterpreted as an unmanaged target. The raw manifest bytes are
    // kept alongside the parsed form: an update that fails after writing
    // the new manifest rolls back by restoring exactly these bytes.
    let manifest_rel = format!("{SKILL_DIR}/{MANIFEST_FILE}");
    let installed = match (
        dir_kind,
        pin.kind(&manifest_rel)
            .map_err(|err| io_err(&root.join(&manifest_rel), err))?,
    ) {
        (Some(EntryKind::Directory), Some(EntryKind::File)) => {
            let bytes = pin
                .read_file(&manifest_rel)
                .map_err(|err| io_err(&root.join(&manifest_rel), err))?
                .ok_or_else(|| {
                    CliError::Profile(format!(
                        "refusing to touch the authoring skill: '{manifest_rel}' \
                         vanished while reading it"
                    ))
                })?;
            Some((parse_installed_manifest(&bytes)?, bytes))
        }
        (Some(EntryKind::Directory), Some(_)) => {
            return Err(CliError::Usage(format!(
                "refusing to touch the authoring skill: '{manifest_rel}' exists \
                 and is not a regular file"
            )));
        }
        _ => None,
    };

    let header = |installed: Option<&semver::Version>| {
        let mut out = vec![
            format!("install --authoring-skill --scope {}", scope.flag_value()),
            match &checkout.commit {
                Some(commit) => format!("source: {SKILL_SOURCE} at commit {commit}"),
                None => format!("source: {SKILL_SOURCE}"),
            },
            format!("skill version: {version}"),
        ];
        if let Some(installed) = installed {
            out.push(format!("installed version: {installed}"));
        }
        out.push(format!("target: {}", target_dir.display()));
        out
    };

    if let Some((installed, installed_manifest)) = installed {
        if installed.version > version {
            return Err(CliError::Usage(format!(
                "refusing to downgrade the authoring skill from {} to \
                 {version}: the installed version is newer than the remote \
                 payload; remove the installed skill first to install an \
                 older version",
                installed.version
            )));
        }

        // Every managed path below walks the installed tree once: a
        // symlink or special entry anywhere refuses before anything is
        // written.
        let mut target_files = BTreeMap::new();
        collect_target_files(&pin, SKILL_DIR, "", &mut target_files)?;

        if installed.version == version {
            // Same version: local drift (a managed file modified or
            // missing) and same-version remote drift (the remote payload
            // no longer matching the recorded hashes) both refuse; only
            // a fully matching install is a no-op.
            let mut refusals = Vec::new();
            for (rel, expected) in &installed.files {
                match target_files.get(rel) {
                    Some(bytes) if sha256_hex(bytes) == *expected => {}
                    Some(_) => refusals.push(format!(
                        "{SKILL_DIR}/{rel} was modified locally; refusing to \
                         touch it"
                    )),
                    None => refusals.push(format!(
                        "{SKILL_DIR}/{rel} recorded in the installer manifest \
                         is missing; refusing to continue"
                    )),
                }
            }
            if !refusals.is_empty() {
                return Err(CliError::Usage(format!(
                    "refusing to touch the authoring skill:\n  - {}",
                    refusals.join("\n  - ")
                )));
            }
            let drifted = installed.files.len() != files.len()
                || files.iter().any(|(rel, bytes)| {
                    installed.files.get(rel).map(String::as_str) != Some(sha256_hex(bytes).as_str())
                });
            if drifted {
                return Err(CliError::Usage(format!(
                    "refusing to install the authoring skill: the remote \
                     payload for version {version} differs from the payload \
                     recorded in the installer manifest; refusing to replace \
                     a same-version install"
                )));
            }
            let mut out = header(Some(&installed.version));
            for (rel, _) in &files {
                out.push(format!("unchanged {SKILL_DIR}/{rel}"));
            }
            out.push(format!(
                "the omp-profiles-skill skill (version {version}) is already \
                 up to date at {}",
                target_dir.display()
            ));
            return crate::finish("install", json, out, 0);
        }

        // Update: preflight every managed file against its recorded hash
        // and every new payload path against untracked content; any
        // deviation refuses the whole update with the target untouched.
        let mut refusals = Vec::new();
        // Structural preflight first: a file↔directory transition between
        // the installed tree and the new payload can never be applied
        // without destroying content mid-update, so it refuses here —
        // before any write or removal, on dry runs exactly as on real
        // runs. `target_files` is the complete installed tree (managed,
        // untracked, and the manifest), so every ancestor and descendant
        // collision is caught, including a payload path that would
        // descend through the manifest file itself.
        for (rel, _) in &files {
            let mut prefix = String::new();
            for component in rel.split('/') {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(component);
                if prefix == *rel {
                    break;
                }
                if target_files.contains_key(&prefix) {
                    refusals.push(format!(
                        "{SKILL_DIR}/{rel} in the new payload would turn the \
                         installed file {SKILL_DIR}/{prefix} into a directory; \
                         refusing to change a file into a directory during an \
                         update"
                    ));
                }
            }
            let dir_prefix = format!("{rel}/");
            let mut has_descendants = false;
            for existing in target_files.range(dir_prefix.clone()..) {
                if !existing.0.starts_with(&dir_prefix) {
                    break;
                }
                has_descendants = true;
                refusals.push(format!(
                    "{SKILL_DIR}/{rel} in the new payload would replace the \
                     installed directory {SKILL_DIR}/{rel} (containing \
                     {SKILL_DIR}/{}) with a file; refusing to change a \
                     directory into a file during an update",
                    existing.0
                ));
            }
            if !has_descendants {
                // An empty directory holds no files, so the installed-tree
                // scans above cannot see it; probe the anchored entry kind
                // directly so a payload file can never replace one.
                let path = format!("{SKILL_DIR}/{rel}");
                if let Some(EntryKind::Directory) = pin
                    .kind(&path)
                    .map_err(|err| io_err(&root.join(&path), err))?
                {
                    refusals.push(format!(
                        "{SKILL_DIR}/{rel} in the new payload would replace \
                         the installed empty directory {SKILL_DIR}/{rel} with \
                         a file; refusing to change a directory into a file \
                         during an update"
                    ));
                }
            }
        }
        for (rel, expected) in &installed.files {
            match target_files.get(rel) {
                Some(bytes) if sha256_hex(bytes) == *expected => {}
                Some(_) => refusals.push(format!(
                    "{SKILL_DIR}/{rel} was modified locally; refusing to \
                     update over it"
                )),
                None => refusals.push(format!(
                    "{SKILL_DIR}/{rel} recorded in the installer manifest is \
                     missing; refusing to update"
                )),
            }
        }
        for (rel, bytes) in &files {
            if installed.files.contains_key(rel) {
                continue;
            }
            if let Some(existing) = target_files.get(rel)
                && existing != bytes
            {
                refusals.push(format!(
                    "{SKILL_DIR}/{rel} is not managed by the installer and \
                     differs from the new payload; refusing to overwrite it"
                ));
            }
        }
        if !refusals.is_empty() {
            return Err(CliError::Usage(format!(
                "refusing to update the authoring skill:\n  - {}",
                refusals.join("\n  - ")
            )));
        }

        let payload_rels: BTreeSet<&str> = files.iter().map(|(rel, _)| rel.as_str()).collect();
        let obsolete: Vec<&String> = installed
            .files
            .keys()
            .filter(|rel| !payload_rels.contains(rel.as_str()))
            .collect();
        let mut out = header(Some(&installed.version));
        let mut written = 0usize;
        let mut unchanged = 0usize;
        if dry_run {
            for (rel, bytes) in &files {
                let path = format!("{SKILL_DIR}/{rel}");
                match target_files.get(rel) {
                    Some(existing) if existing == bytes => {
                        unchanged += 1;
                        out.push(format!("unchanged {path}"));
                    }
                    _ => out.push(format!("would write {path}")),
                }
            }
            for rel in &obsolete {
                out.push(format!("would remove {SKILL_DIR}/{rel}"));
            }
            out.push(format!("would write {manifest_rel}"));
            out.push(format!(
                "dry-run: no changes made (update from {} to {version}: {} \
                 file(s) would be written, {} removed, {unchanged} unchanged)",
                installed.version,
                files.len() - unchanged + 1,
                obsolete.len()
            ));
            return crate::finish("install", json, out, 0);
        }

        // The update applies in four phases — payload writes, obsolete
        // quarantine, the manifest write, and the quarantine cleanup —
        // and every mutation is journaled so a failure in any phase rolls
        // the earlier ones back, restoring the pre-update tree. The
        // rollback never clobbers a change made after this run's own
        // mutation: a written file is restored only while its bytes are
        // still the ones this run wrote, and a quarantined file is moved
        // back only while its original path is still free; anything else
        // is preserved in place and named in the error report.
        let mut journal: Vec<UpdateMutation> = Vec::new();

        // Phase 0: the quarantine directory for obsolete managed files —
        // anchored inside the skill directory (the same filesystem by
        // construction), owner-only, and named with a per-run nonce so it
        // can never collide with a payload path. The cleanup phase (or
        // the rollback) removes it again.
        let quarantine_rel = if obsolete.is_empty() {
            None
        } else {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let rel = format!(
                "{SKILL_DIR}/{QUARANTINE_PREFIX}{}-{nonce}",
                std::process::id()
            );
            pin.makedirs(&rel, 0o700, true)
                .map_err(|err| io_err(&root.join(&rel), err))?;
            Some(rel)
        };

        // Phase 1: payload writes.
        for (rel, bytes) in &files {
            let path = format!("{SKILL_DIR}/{rel}");
            match target_files.get(rel) {
                Some(existing) if existing == bytes => {
                    unchanged += 1;
                    out.push(format!("unchanged {path}"));
                }
                _ => {
                    // Capture the replaced file's mode before the write
                    // so a rollback restores the previous bytes with the
                    // previous mode (e.g. executable bits), not the
                    // 0o600 write default.
                    let previous_mode = match target_files.get(rel) {
                        Some(_) => match pin.file_mode(&path) {
                            Ok(mode) => mode,
                            Err(err) => {
                                return Err(rollback_error(
                                    io_err(&root.join(&path), err),
                                    rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                                ));
                            }
                        },
                        None => None,
                    };
                    if let Err(err) = pin.write_atomic(&path, bytes, None) {
                        return Err(rollback_error(
                            io_err(&root.join(&path), err),
                            rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                        ));
                    }
                    journal.push(UpdateMutation::Written {
                        rel: rel.clone(),
                        previous: target_files.get(rel).cloned(),
                        previous_mode,
                        written: bytes.clone(),
                    });
                    written += 1;
                    out.push(format!("updated {path}"));
                    // Test-only seam (`cfg(test)` only; absent from runtime
                    // binaries): fires once after the first payload write;
                    // an error aborts the update here, rolling the write
                    // back before the remaining writes, the quarantine,
                    // and the manifest write.
                    #[cfg(test)]
                    if let Err(err) = update_test_seam::after_first_payload_write() {
                        return Err(rollback_error(
                            io_err(&root.join(&path), err),
                            rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                        ));
                    }
                }
            }
        }

        // Phase 2: obsolete managed files. Each is atomically renamed
        // into the quarantine and the moved bytes are re-read and
        // verified against the recorded hash before anything is deleted:
        // a file that no longer matches was modified after the preflight,
        // so it is moved straight back — never over a concurrently
        // recreated original — and the update refuses and rolls back.
        // Test-only seam (`cfg(test)` only; absent from runtime
        // binaries): fires once here — after the preflight and the
        // payload writes, immediately before the first obsolete managed
        // file is quarantined — so a test can synchronously edit an
        // obsolete file mid-update.
        #[cfg(test)]
        update_test_seam::before_obsolete_removal();
        let mut removed = 0usize;
        if let Some(quarantine) = &quarantine_rel {
            for (index, rel) in obsolete.iter().enumerate() {
                let path = format!("{SKILL_DIR}/{rel}");
                let entry = format!("{quarantine}/{index}");
                if let Err(err) = pin.rename(&path, &entry) {
                    return Err(rollback_error(
                        io_err(&root.join(&path), err),
                        rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                    ));
                }
                let expected = &installed.files[rel.as_str()];
                let moved = pin.read_file(&entry).ok().flatten();
                match moved {
                    Some(bytes) if sha256_hex(&bytes) == *expected => {
                        // The quarantined entry's mode is journaled so a
                        // rollback that can no longer move the same inode
                        // back can still recreate the file faithfully. A
                        // lookup failure must never be silently treated
                        // as an absent mode: the update aborts, the
                        // quarantined file is moved straight back — the
                        // same inode, so its mode is preserved — never
                        // over a concurrently recreated original, and
                        // every earlier mutation rolls back. When the
                        // quarantined entry vanishes before that move,
                        // the already-read verified bytes are recreated
                        // no-replace at the original path instead, with
                        // the mode recovered by a direct retry where one
                        // was found; a concurrently recreated original is
                        // never overwritten.
                        // Test-only seam (`cfg(test)` only; absent from
                        // runtime binaries): fires once immediately before
                        // the quarantine entry's mode lookup; an injected
                        // error aborts the update exactly like a real
                        // lookup failure.
                        #[cfg(test)]
                        let mode = match update_test_seam::before_quarantined_mode_lookup() {
                            Ok(()) => pin.file_mode(&entry),
                            Err(err) => Err(err),
                        };
                        #[cfg(not(test))]
                        let mode = pin.file_mode(&entry);
                        let mode = match mode {
                            Ok(mode) => mode,
                            Err(err) => {
                                let mut report = Vec::new();
                                // The lookup failure must not silently
                                // discard the quarantined entry's mode:
                                // retry it once directly against the
                                // pinned descriptor so a byte-for-byte
                                // restore below can recreate the file
                                // faithfully; a repeated failure simply
                                // leaves the mode unknown.
                                let mode = pin.file_mode(&entry).ok().flatten();
                                #[cfg(test)]
                                update_test_seam::after_quarantined_mode_lookup_failure(
                                    &entry, &path,
                                );
                                match pin.move_noreplace(&entry, &path) {
                                    Ok(()) => {}
                                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                        report.push(format!(
                                            "{path} was recreated while the update ran; \
                                             refusing to clobber it — the quarantined copy \
                                             remains at {entry}"
                                        ));
                                    }
                                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                        // NotFound has two distinct
                                        // causes: the quarantine entry
                                        // vanished, or the original's
                                        // parent directory is missing.
                                        // Only the first can be healed
                                        // from the verified bytes read
                                        // above.
                                        match pin.file_mode(&entry) {
                                            Ok(Some(_)) => report.push(format!(
                                                "could not move {path} back from \
                                                 quarantine (the original's parent \
                                                 directory is missing); the verified \
                                                 bytes remain at {entry}"
                                            )),
                                            Ok(None) => {
                                                // The verified quarantine
                                                // entry disappeared before
                                                // it could be moved back;
                                                // recreate the file from
                                                // the bytes read and
                                                // verified above, keeping
                                                // the recovered mode where
                                                // one was found — never
                                                // over a concurrently
                                                // recreated original. When
                                                // the original was in fact
                                                // concurrently recreated,
                                                // the verified bytes are
                                                // instead preserved under
                                                // a no-replace recovery
                                                // name inside the anchored
                                                // quarantine, and the
                                                // report names where they
                                                // remain.
                                                #[cfg(test)]
                                                update_test_seam::before_missing_quarantine_restore(
                                                    &entry, &path,
                                                );
                                                match pin.write_exclusive(&path, &bytes, mode) {
                                                    Ok(true) => {}
                                                    Ok(false) => {
                                                        let preserved = preserve_recovered_bytes(
                                                            &pin, &entry, &bytes, mode,
                                                        );
                                                        report.push(format!(
                                                            "{path} was recreated while the \
                                                             update ran; refusing to clobber \
                                                             it — {preserved}"
                                                        ));
                                                    }
                                                    Err(err) => report.push(format!(
                                                        "could not recreate {path} from \
                                                         the verified bytes read from \
                                                         quarantine: {err}"
                                                    )),
                                                }
                                            }
                                            Err(err) => report.push(format!(
                                                "could not move {path} back from \
                                                 quarantine (NotFound) and could not \
                                                 determine whether the quarantined \
                                                 copy at {entry} still exists ({err}); \
                                                 leaving it untouched"
                                            )),
                                        }
                                    }
                                    Err(move_err) => report.push(format!(
                                        "could not move {path} back from quarantine \
                                         ({move_err}); its bytes remain at {entry}"
                                    )),
                                }
                                report.extend(rollback_update(
                                    &pin,
                                    &journal,
                                    quarantine_rel.as_deref(),
                                ));
                                return Err(rollback_error(io_err(&root.join(&path), err), report));
                            }
                        };
                        journal.push(UpdateMutation::Quarantined {
                            rel: (*rel).clone(),
                            entry,
                            bytes,
                            mode,
                        });
                        removed += 1;
                        out.push(format!("removed {path}"));
                        // Test-only seam (`cfg(test)` only; absent from
                        // runtime binaries): fires once after the first
                        // obsolete file has been renamed into the
                        // quarantine, re-read, verified against its
                        // recorded hash, and journaled; an error aborts
                        // the update here and rolls every journaled
                        // mutation back.
                        #[cfg(test)]
                        if let Err(err) = update_test_seam::after_first_obsolete_quarantined() {
                            return Err(rollback_error(
                                io_err(&root.join(&path), err),
                                rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                            ));
                        }
                    }
                    moved => {
                        // The moved bytes no longer match the recorded
                        // hash: the file changed after the preflight.
                        // Move it straight back — never over a
                        // concurrently recreated original — roll
                        // everything else back, and refuse.
                        let mut report = Vec::new();
                        match pin.move_noreplace(&entry, &path) {
                            Ok(()) => {}
                            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                report.push(format!(
                                    "{path} was recreated while the update ran; \
                                     refusing to clobber it — the modified bytes \
                                     remain quarantined at {entry}"
                                ));
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                // The quarantined copy vanished before it
                                // could be moved back; recreate the file
                                // from the bytes read above, when any.
                                match moved {
                                    Some(bytes) => match pin.write_exclusive(&path, &bytes, None) {
                                        Ok(true) => {}
                                        Ok(false) => report.push(format!(
                                            "{path} was recreated while the \
                                                 update ran; refusing to clobber \
                                                 it — its modified bytes could \
                                                 not be restored"
                                        )),
                                        Err(err) => report.push(format!(
                                            "could not recreate {path} from \
                                                 the modified bytes read from \
                                                 quarantine: {err}"
                                        )),
                                    },
                                    None => report.push(format!(
                                        "could not restore {path}: the quarantined \
                                         copy at {entry} vanished while the \
                                         update ran"
                                    )),
                                }
                            }
                            Err(err) => report.push(format!(
                                "could not move the modified {path} back from \
                                 quarantine ({err}); its bytes remain at {entry}"
                            )),
                        }
                        report.extend(rollback_update(&pin, &journal, quarantine_rel.as_deref()));
                        return Err(rollback_error(
                            CliError::Usage(format!(
                                "refusing to update the authoring skill: {path} \
                                 no longer matches its recorded hash (it changed \
                                 while the update ran)"
                            )),
                            report,
                        ));
                    }
                }
            }
        }

        // Phase 3: the manifest, last of the tree mutations so it never
        // describes files that are not on disk yet. The replaced
        // manifest's mode is journaled too, so a rollback restores its
        // bytes with their mode (see phase 1).
        let previous_mode = match pin.file_mode(&manifest_rel) {
            Ok(mode) => mode,
            Err(err) => {
                return Err(rollback_error(
                    io_err(&root.join(&manifest_rel), err),
                    rollback_update(&pin, &journal, quarantine_rel.as_deref()),
                ));
            }
        };
        if let Err(err) = pin.write_atomic(&manifest_rel, &manifest, None) {
            return Err(rollback_error(
                io_err(&root.join(&manifest_rel), err),
                rollback_update(&pin, &journal, quarantine_rel.as_deref()),
            ));
        }
        journal.push(UpdateMutation::Written {
            rel: MANIFEST_FILE.to_string(),
            previous: Some(installed_manifest),
            previous_mode,
            written: manifest.clone(),
        });
        out.push(format!("wrote {manifest_rel}"));

        // Phase 4: delete the quarantined obsolete files. A failure here
        // rolls the whole update back like any other phase; the
        // quarantined bytes are still journaled, so the rollback can
        // recreate even entries the failed cleanup already deleted.
        if let Some(quarantine) = &quarantine_rel
            && let Err(err) = pin.remove_tree(quarantine)
        {
            return Err(rollback_error(
                io_err(&root.join(quarantine), err),
                rollback_update(&pin, &journal, quarantine_rel.as_deref()),
            ));
        }
        out.push(format!(
            "updated the omp-profiles-skill skill from {} to {version} in \
             {} ({written} written, {removed} removed, {unchanged} unchanged)",
            installed.version,
            target_dir.display()
        ));
        return crate::finish("install", json, out, 0);
    }

    // No manifest: a fresh install when the target directory is absent,
    // otherwise an unmanaged directory that may only be adopted when its
    // complete regular-file set is byte-identical to the current payload.
    if dir_kind.is_some() {
        let mut target_files = BTreeMap::new();
        collect_target_files(&pin, SKILL_DIR, "", &mut target_files)?;
        let payload_rels: BTreeSet<&str> = files.iter().map(|(rel, _)| rel.as_str()).collect();
        let extras: Vec<&str> = target_files
            .keys()
            .map(String::as_str)
            .filter(|rel| !payload_rels.contains(rel))
            .collect();
        if !extras.is_empty() {
            return Err(CliError::Usage(format!(
                "refusing to adopt the existing authoring skill at {}: it \
                 contains files the current payload does not ({}); remove \
                 them or the directory to install",
                target_dir.display(),
                extras.join(", ")
            )));
        }
        // Adoption requires the complete regular-file set to be
        // byte-identical to the payload: a missing or differing payload
        // file means the directory is not this installer's output.
        let mut mismatched: Vec<String> = Vec::new();
        for (rel, bytes) in &files {
            match target_files.get(rel) {
                Some(existing) if existing == bytes => {}
                Some(_) => mismatched.push(format!("{rel} differs from the payload")),
                None => mismatched.push(format!("{rel} is missing")),
            }
        }
        if !mismatched.is_empty() {
            return Err(CliError::Usage(format!(
                "refusing to adopt the existing authoring skill at {}: its \
                 files do not match the current payload ({}); remove the \
                 directory to install",
                target_dir.display(),
                mismatched.join(", ")
            )));
        }
    }

    // Plan every file before the first write: a symlinked component, a
    // byte-different file, or a non-file entry anywhere refuses the whole
    // install with the filesystem untouched.
    let manifest_entry = (MANIFEST_FILE.to_string(), manifest);
    let mut refusals: Vec<String> = Vec::new();
    let mut plan: Vec<(&str, &[u8], Action)> = Vec::new();
    for (rel, bytes) in files.iter().chain(std::iter::once(&manifest_entry)) {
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
                    Some(existing) if existing == *bytes => {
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

    let mut out = header(None);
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
            "installed the omp-profiles-skill skill (version {version}) into {} \
             ({written} written, {unchanged} unchanged)",
            target_dir.display()
        ));
    }
    crate::finish("install", json, out, 0)
}

/// One mutation an update applied to the target tree, journaled so a
/// later failure can undo it. The journal carries the bytes (and, for
/// written files, the mode) each mutation needs to be undone: rollback
/// must not depend on the quarantine directory or on re-reading a file
/// a failed cleanup may already have deleted.
enum UpdateMutation {
    /// `write_atomic` replaced (or created) the payload-relative file
    /// `rel`. `previous` holds the bytes it replaced (`None` when the
    /// file was absent) and `previous_mode` their permission bits, so
    /// rollback restores both; `written` holds the bytes this run wrote.
    Written {
        rel: String,
        previous: Option<Vec<u8>>,
        previous_mode: Option<u32>,
        written: Vec<u8>,
    },
    /// The obsolete managed file at payload-relative `rel` was renamed
    /// into the quarantine entry `entry` (a full
    /// `{SKILL_DIR}/{QUARANTINE_PREFIX}…` path) after its moved bytes
    /// verified against the recorded hash; `bytes` are those verified
    /// bytes and `mode` their permission bits at quarantine time, so a
    /// rollback that can no longer move the same inode back can still
    /// recreate the file faithfully.
    Quarantined {
        rel: String,
        entry: String,
        bytes: Vec<u8>,
        mode: Option<u32>,
    },
}

/// Preserve already-verified bytes whose original path turned out to be
/// concurrently recreated, so the only remaining copy is never silently
/// dropped: the bytes are published under the first free candidate name
/// inside the update's anchored, same-filesystem quarantine directory,
/// starting at the quarantine entry's own (now-vacated) name. Every
/// candidate is published with the pinned no-replace
/// [`RootFd::write_exclusive`] — an existing entry is never overwritten —
/// so a name collision simply moves on to the next candidate, and the
/// recovered mode is applied where one was found. Returns the report
/// fragment naming where the bytes remain; when every candidate is
/// occupied the fragment says so — identifying the bytes by hash — and
/// when publication itself fails the fragment carries that error, so the
/// copy is never discarded silently.
fn preserve_recovered_bytes(pin: &RootFd, entry: &str, bytes: &[u8], mode: Option<u32>) -> String {
    // Candidate 0 is the vacated quarantine entry itself; collisions
    // retry under numbered `.recovered-N` siblings, all anchored inside
    // the same quarantine directory.
    for attempt in 0..8 {
        let candidate = if attempt == 0 {
            entry.to_string()
        } else {
            format!("{entry}.recovered-{attempt}")
        };
        match pin.write_exclusive(&candidate, bytes, mode) {
            Ok(true) => return format!("its verified bytes were preserved at {candidate}"),
            Ok(false) => {}
            Err(err) => {
                return format!("its verified bytes could not be preserved at {candidate}: {err}");
            }
        }
    }
    format!(
        "its verified bytes could not be preserved: every recovery name \
         for {entry} is occupied; the bytes (sha256 {}) survive nowhere \
         on disk",
        sha256_hex(bytes)
    )
}

/// Undo every journaled mutation in reverse order after a mid-update
/// failure, then best-effort remove the quarantine directory. The
/// rollback never clobbers a change made after this run's own mutation:
/// a written file is first renamed into the quarantine — atomically
/// pinning the exact bytes the restore decision applies to — and only
/// when those bytes are still the ones this run wrote are they removed
/// and the previous bytes (with their previous mode) published under a
/// no-replace create; any other content is moved straight back, never
/// over a concurrently recreated original. A rename that fails only
/// because the quarantine destination disappeared between its creation
/// and the rename is retried after the destination is recreated; only a
/// source that is actually gone is reported as vanished. A quarantined
/// file is moved
/// back only while its original path is still free (a concurrently
/// recreated original is preserved, with the quarantined copy left in
/// place); when only the original's parent directory disappeared, the
/// parent is recreated and the move retried so the same inode returns,
/// and when the quarantined copy itself vanished, the file is recreated
/// from the journaled verified bytes and mode under a no-replace write.
/// Returns one report line per mutation that could not be fully
/// undone.
fn rollback_update(
    pin: &RootFd,
    journal: &[UpdateMutation],
    quarantine_rel: Option<&str>,
) -> Vec<String> {
    let mut report = Vec::new();
    // Written-file rollback needs an anchored quarantine to take files
    // aside into; the update's own is reused when it exists, otherwise
    // a rollback-dedicated one is created on first need and removed
    // again below.
    let mut owned_quarantine: Option<String> = None;
    for (index, mutation) in journal.iter().rev().enumerate() {
        match mutation {
            UpdateMutation::Written {
                rel,
                previous,
                previous_mode,
                written,
            } => {
                let path = format!("{SKILL_DIR}/{rel}");
                let quarantine = match quarantine_rel {
                    Some(quarantine) => quarantine.to_string(),
                    None => match &owned_quarantine {
                        Some(quarantine) => quarantine.clone(),
                        None => {
                            let nonce = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|elapsed| elapsed.as_nanos())
                                .unwrap_or(0);
                            let quarantine = format!(
                                "{SKILL_DIR}/{QUARANTINE_PREFIX}rollback-{}-{nonce}",
                                std::process::id()
                            );
                            owned_quarantine = Some(quarantine.clone());
                            quarantine
                        }
                    },
                };
                if let Err(err) = pin.makedirs(&quarantine, 0o700, true) {
                    report.push(format!(
                        "could not restore {path}: no quarantine directory \
                         to take it aside into ({err})"
                    ));
                    continue;
                }
                // Test-only seam (`cfg(test)` only; absent from runtime
                // binaries): fires once after the quarantine directory has
                // been created and before the first journaled written file
                // is renamed into it, passing the pin-root-relative
                // quarantine path so the test can remove that empty
                // destination directory.
                #[cfg(test)]
                update_test_seam::before_rollback_rename(&quarantine);
                let entry = format!("{quarantine}/written-{index}");
                match pin.rename(&path, &entry) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        // NotFound is ambiguous: the source may have
                        // vanished, or only the quarantine destination
                        // directory may have disappeared between the
                        // makedirs above and the rename. Inspect the
                        // source before deciding.
                        match pin.exists(&path) {
                            Ok(true) => {
                                // The source is still there: recreate the
                                // anchored quarantine destination and
                                // retry the rename.
                                if let Err(err) = pin
                                    .makedirs(&quarantine, 0o700, true)
                                    .and_then(|()| pin.rename(&path, &entry))
                                {
                                    report.push(format!(
                                        "could not take {path} aside to roll \
                                         it back: its quarantine destination \
                                         disappeared and the retry failed \
                                         ({err}); any bytes this update wrote \
                                         remain at {path}"
                                    ));
                                    continue;
                                }
                            }
                            Ok(false) => {
                                report.push(format!(
                                    "{path} vanished after this update wrote it; \
                                     nothing to restore over"
                                ));
                                continue;
                            }
                            Err(err) => {
                                report.push(format!(
                                    "could not take {path} aside to roll it \
                                     back ({err}) and could not re-check \
                                     whether it still exists"
                                ));
                                continue;
                            }
                        }
                    }
                    Err(err) => {
                        report.push(format!(
                            "could not take {path} aside to roll it back: {err}"
                        ));
                        continue;
                    }
                }
                match pin.read_file(&entry) {
                    Ok(Some(taken)) if &taken == written => {
                        // The taken bytes are the ones this run wrote, so
                        // removing them and restoring the previous bytes
                        // with their previous mode cannot clobber anyone
                        // else's edit: a file recreated at the now-free
                        // path is never replaced (the no-replace create
                        // fails instead).
                        // Test-only seam (`cfg(test)` only; absent from
                        // runtime binaries): fires once after the taken
                        // bytes matched the bytes this run wrote and
                        // before the restore/remove below; an error is
                        // reported as this file's restore failure.
                        #[cfg(test)]
                        if let Err(err) = update_test_seam::after_rollback_match(rel) {
                            // Put the taken bytes back when the path is
                            // still free, mirroring the pre-quarantine
                            // behavior of leaving the written file in
                            // place on a restore failure.
                            let _ = pin.move_noreplace(&entry, &path);
                            report.push(format!("could not restore {path}: {err}"));
                            continue;
                        }
                        let undone = match previous {
                            Some(bytes) => pin.write_exclusive(&path, bytes, *previous_mode),
                            None => Ok(true),
                        };
                        match undone {
                            Ok(true) => {
                                if let Err(err) = pin.remove_file(&entry) {
                                    report.push(format!(
                                        "could not remove the quarantined copy of \
                                         {path} at {entry}: {err}"
                                    ));
                                }
                            }
                            Ok(false) => report.push(format!(
                                "{path} was recreated while the update ran; \
                                 refusing to clobber it — the bytes this \
                                 update wrote remain quarantined at {entry}"
                            )),
                            Err(err) => {
                                report.push(format!("could not restore {path}: {err}"));
                            }
                        }
                    }
                    Ok(Some(_)) => {
                        // The taken bytes are not the ones this run
                        // wrote: the file changed again after the write.
                        // Move it straight back — never over a
                        // concurrently recreated original.
                        match pin.move_noreplace(&entry, &path) {
                            Ok(()) => report.push(format!(
                                "{path} changed again after this update wrote it; \
                                 leaving the newer content in place"
                            )),
                            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                report.push(format!(
                                    "{path} was recreated while the update ran; \
                                     refusing to clobber it — the newer bytes \
                                     remain quarantined at {entry}"
                                ));
                            }
                            Err(err) => report.push(format!(
                                "could not move {path} back from quarantine ({err}); \
                                 its newer bytes remain at {entry}"
                            )),
                        }
                    }
                    Ok(None) => {
                        report.push(format!(
                            "could not restore {path}: its quarantined copy at \
                             {entry} vanished while the update ran"
                        ));
                    }
                    Err(err) => {
                        // The taken bytes could not be verified: put the
                        // file back rather than leave its path empty.
                        match pin.move_noreplace(&entry, &path) {
                            Ok(()) => report
                                .push(format!("could not re-read {path} to roll it back: {err}")),
                            Err(move_err) => report.push(format!(
                                "could not re-read {path} to roll it back ({err}) \
                                 and could not move it back from {entry} ({move_err})"
                            )),
                        }
                    }
                }
            }
            UpdateMutation::Quarantined {
                rel,
                entry,
                bytes,
                mode,
            } => {
                let path = format!("{SKILL_DIR}/{rel}");
                match pin.move_noreplace(entry, &path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        report.push(format!(
                            "{path} was recreated while the update ran; refusing \
                             to clobber it — the quarantined copy remains at {entry}"
                        ));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        // NotFound is ambiguous: either the quarantined
                        // copy vanished (a failed cleanup deleted it) or
                        // only the original's parent directory is gone.
                        // Inspect the source before deciding.
                        match pin.read_file(entry) {
                            Ok(Some(moved)) if &moved == bytes => {
                                // The verified copy is still there: the
                                // original's parent must have
                                // disappeared. Recreate it and retry the
                                // no-replace move, so the same inode —
                                // with its mode — returns and no
                                // duplicate quarantine entry remains.
                                let parent = path
                                    .rsplit_once('/')
                                    .map(|(parent, _)| parent)
                                    .unwrap_or_default();
                                let restored = pin
                                    .makedirs(parent, 0o777, false)
                                    .and_then(|()| pin.move_noreplace(entry, &path));
                                match restored {
                                    Ok(()) => {}
                                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                                        report.push(format!(
                                            "{path} was recreated while the update \
                                             ran; refusing to clobber it — the \
                                             quarantined copy remains at {entry}"
                                        ));
                                    }
                                    Err(err) => report.push(format!(
                                        "could not move {path} back from quarantine \
                                         ({err}); its bytes remain at {entry}"
                                    )),
                                }
                            }
                            Ok(Some(_)) => {
                                // The quarantined copy no longer holds
                                // the verified bytes: leave it in place
                                // rather than restore unverified
                                // content.
                                report.push(format!(
                                    "could not restore {path}: the quarantined copy \
                                     at {entry} no longer matches the bytes \
                                     verified during the update; it was left in \
                                     place"
                                ));
                            }
                            Ok(None) => {
                                // The quarantined copy is gone: recreate
                                // the file from the journaled verified
                                // bytes and mode, still without
                                // replacing a concurrently recreated
                                // original.
                                match pin.write_exclusive(&path, bytes, *mode) {
                                    Ok(true) => {}
                                    Ok(false) => report.push(format!(
                                        "{path} was recreated while the update ran; \
                                         refusing to clobber it — its verified \
                                         bytes could not be restored"
                                    )),
                                    Err(err) => report.push(format!(
                                        "could not recreate {path} from its \
                                         journaled bytes: {err}"
                                    )),
                                }
                            }
                            Err(err) => report.push(format!(
                                "could not re-check the quarantined copy at \
                                 {entry} ({err}); {path} was not restored"
                            )),
                        }
                    }
                    Err(err) => report.push(format!(
                        "could not move {path} back from quarantine ({err}); \
                         its bytes remain at {entry}"
                    )),
                }
            }
        }
    }
    if let Some(quarantine) = quarantine_rel {
        // Best-effort: removes the directory only when empty. A
        // preserved quarantined copy (reported above) deliberately
        // keeps it — and the preserved bytes — in place.
        let _ = pin.try_remove_empty_dir(quarantine);
    }
    if let Some(quarantine) = owned_quarantine {
        // Same best-effort cleanup for the rollback-dedicated
        // quarantine: kept only when a preserved copy remains inside.
        let _ = pin.try_remove_empty_dir(&quarantine);
    }
    report
}

/// Combine the failure that triggered a rollback with the rollback's
/// own report of everything it could not undo. With an empty report the
/// cause is returned unchanged; otherwise the cause is reclassified as
/// a profile problem (or kept a usage refusal) with the un-rolled-back
/// mutations appended.
fn rollback_error(cause: CliError, report: Vec<String>) -> CliError {
    if report.is_empty() {
        return cause;
    }
    let message = format!(
        "{cause}\nthe update was rolled back, but not everything could be \
         restored:\n  - {}",
        report.join("\n  - ")
    );
    match cause {
        CliError::Usage(_) => CliError::Usage(message),
        _ => CliError::Profile(message),
    }
}

/// Test-only seam for the deterministic update-path unit tests in
/// `authoring_skill_update_tests.rs`. Compiled only under `cfg(test)`, so no
/// hook, flag, or branch reaches runtime (release or debug) binaries. The
/// update path consults this seam at eight points: after the first payload
/// write; before obsolete-file quarantine; before quarantined mode lookup;
/// after first obsolete quarantine; before rollback renames a written file;
/// after rollback matches a written file; after confirming a missing
/// quarantine entry and immediately before restoring its verified bytes;
/// and after an obsolete quarantine mode lookup fails. With no hooks
/// installed every consultation is a no-op, so update semantics are
/// unchanged; each hook fires at most once per run (it is taken on first
/// use). Hooks live in a thread-local: cargo runs each `#[test]` on its own
/// thread, so parallel tests never observe each other's hooks.
#[cfg(test)]
mod update_test_seam {
    use std::cell::RefCell;
    use std::io;
    /// Callback type used by the rollback-match test hook.
    pub(super) type AfterRollbackMatchHook = Box<dyn FnMut(&str) -> io::Result<()>>;
    pub(super) type AfterQuarantinedModeLookupFailureHook = Box<dyn FnMut(&str, &str)>;
    pub(super) type BeforeRollbackRenameHook = Box<dyn FnMut(&str)>;
    pub(super) type BeforeMissingQuarantineRestoreHook = Box<dyn FnMut(&str, &str)>;

    /// Hooks the update path invokes at its injection points.
    #[derive(Default)]
    pub(super) struct UpdateHooks {
        /// Invoked once after the first payload file has been written and
        /// before the next update operation; returning `Err` aborts the
        /// update at that point, reported as an I/O error against the file
        /// just written (the update then rolls its earlier writes back).
        pub(super) after_first_payload_write: Option<Box<dyn FnMut() -> io::Result<()>>>,
        /// Invoked once after the preflight and the payload writes, and
        /// immediately before the first obsolete managed file is
        /// quarantined; the hook edits the target tree synchronously (e.g.
        /// via `std::fs`) to simulate a concurrent modification of an
        /// obsolete managed file.
        pub(super) before_obsolete_removal: Option<Box<dyn FnMut()>>,
        /// Invoked once after the first obsolete managed file has been
        /// renamed into the quarantine, re-read, verified against its
        /// recorded hash, and journaled. The hook may edit the target tree
        /// synchronously (e.g. remove the quarantined file's original
        /// parent directory via `std::fs`) and/or return `Err` to inject a
        /// later failure: the update then aborts and rolls back, with the
        /// error reported against the quarantined file's original path.
        pub(super) after_first_obsolete_quarantined: Option<Box<dyn FnMut() -> io::Result<()>>>,
        /// Invoked once with the payload-relative path of a journaled
        /// written file whose current bytes rollback has just read and
        /// matched against the bytes this run wrote — immediately before
        /// rollback restores or removes that file. The hook may
        /// synchronously replace the file (e.g. via `std::fs`) to simulate
        /// a concurrent edit landing between the match and the restore;
        /// returning `Err` is reported as that file's restore failure.
        pub(super) after_rollback_match: Option<AfterRollbackMatchHook>,
        /// Invoked once with the pin-root-relative path of the quarantine
        /// directory rollback has just created — immediately before the
        /// first journaled written file is renamed into it. The hook
        /// typically removes that still-empty directory (e.g. via
        /// `std::fs`) so the following rename fails with a
        /// destination-parent `NotFound` while the source file still
        /// exists.
        pub(super) before_rollback_rename: Option<BeforeRollbackRenameHook>,
        /// Invoked once immediately before the obsolete quarantine entry's
        /// `file_mode` lookup, after its moved bytes have been verified.
        /// Returning `Err` makes the update behave as if the lookup itself
        /// had failed with that error: the update aborts, the quarantined
        /// file is moved back by inode, and every earlier mutation rolls
        /// back.
        pub(super) before_quarantined_mode_lookup: Option<Box<dyn FnMut() -> io::Result<()>>>,
        /// Invoked after the verified quarantined bytes' mode lookup fails
        /// and immediately before the no-replace restore is attempted.
        /// Receives pin-root-relative quarantine and original paths so tests
        /// can deterministically remove the source or recreate the target.
        pub(super) after_quarantined_mode_lookup_failure:
            Option<AfterQuarantinedModeLookupFailureHook>,
        /// Invoked once after the second mode lookup confirms that a
        /// verified quarantine entry is gone, immediately before its bytes
        /// are restored with a no-replace write. Receives the quarantine
        /// and original paths.
        pub(super) before_missing_quarantine_restore: Option<BeforeMissingQuarantineRestoreHook>,
    }

    thread_local! {
        static HOOKS: RefCell<Option<UpdateHooks>> = const { RefCell::new(None) };
    }

    /// RAII guard returned by [`install`]; uninstalls the hooks when the
    /// installing test finishes, panics included. Not `Send`, so it can
    /// only be dropped on the thread whose hooks it clears.
    pub(super) struct HookGuard {
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            // `try_with`: if TLS is already tearing down there is nothing
            // left to uninstall.
            let _ = HOOKS.try_with(|hooks| *hooks.borrow_mut() = None);
        }
    }

    /// Install `hooks` for the current thread until the returned guard
    /// drops. Panics if hooks are already installed on this thread.
    pub(super) fn install(hooks: UpdateHooks) -> HookGuard {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            assert!(slot.is_none(), "update test hooks already installed");
            *slot = Some(hooks);
        });
        HookGuard {
            _not_send: std::marker::PhantomData,
        }
    }

    /// Injection point (a): fire the once-only hook installed for the first
    /// payload write. No-op without hooks.
    pub(super) fn after_first_payload_write() -> io::Result<()> {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(hooks) = slot.as_mut() else {
                return Ok(());
            };
            match hooks.after_first_payload_write.take() {
                Some(mut hook) => hook(),
                None => Ok(()),
            }
        })
    }

    /// Injection point (b): fire the once-only hook installed for the
    /// obsolete-removal point. No-op without hooks.
    pub(super) fn before_obsolete_removal() {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(hooks) = slot.as_mut()
                && let Some(mut hook) = hooks.before_obsolete_removal.take()
            {
                hook();
            }
        })
    }

    /// Injection point (c): fire the once-only hook installed for the
    /// point just after the first obsolete managed file has been
    /// quarantined, verified, and journaled. No-op without hooks.
    pub(super) fn after_first_obsolete_quarantined() -> io::Result<()> {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(hooks) = slot.as_mut() else {
                return Ok(());
            };
            match hooks.after_first_obsolete_quarantined.take() {
                Some(mut hook) => hook(),
                None => Ok(()),
            }
        })
    }

    /// Injection point (d): fire the once-only hook installed for the
    /// rollback match point, passing the payload-relative path of the
    /// written file about to be restored or removed. No-op without hooks.
    pub(super) fn after_rollback_match(rel: &str) -> io::Result<()> {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(hooks) = slot.as_mut() else {
                return Ok(());
            };
            match hooks.after_rollback_match.take() {
                Some(mut hook) => hook(rel),
                None => Ok(()),
            }
        })
    }

    /// Injection point (e): fire the once-only hook installed for the
    /// point just after rollback created the quarantine directory and
    /// before the first journaled written file is renamed into it,
    /// passing the pin-root-relative quarantine path. No-op without
    /// hooks.
    pub(super) fn before_rollback_rename(quarantine: &str) {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(hooks) = slot.as_mut()
                && let Some(mut hook) = hooks.before_rollback_rename.take()
            {
                hook(quarantine);
            }
        })
    }

    /// Injection point (f): fire the once-only hook installed immediately
    /// before the obsolete quarantine entry's mode lookup. An `Err` is
    /// returned to the caller as the lookup's failure. No-op without
    /// hooks.
    pub(super) fn before_quarantined_mode_lookup() -> io::Result<()> {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(hooks) = slot.as_mut() else {
                return Ok(());
            };
            match hooks.before_quarantined_mode_lookup.take() {
                Some(mut hook) => hook(),
                None => Ok(()),
            }
        })
    }
    /// Injection point after a verified obsolete quarantine entry's mode
    /// lookup fails and before the no-replace restoration attempt.
    pub(super) fn after_quarantined_mode_lookup_failure(entry: &str, path: &str) {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(hooks) = slot.as_mut()
                && let Some(mut hook) = hooks.after_quarantined_mode_lookup_failure.take()
            {
                hook(entry, path);
            }
        })
    }
    /// Injection point (g): fire after the quarantined source is confirmed
    /// missing and immediately before its journaled bytes are restored.
    pub(super) fn before_missing_quarantine_restore(entry: &str, path: &str) {
        HOOKS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some(hooks) = slot.as_mut()
                && let Some(mut hook) = hooks.before_missing_quarantine_restore.take()
            {
                hook(entry, path);
            }
        })
    }
}

/// QA-owned unit tests of the update path, kept in a sibling file and
/// compiled only under `cfg(test)`. The tests drive the production update
/// path through `super::run_at` with hooks from `super::update_test_seam`.
#[cfg(test)]
#[path = "authoring_skill_update_tests.rs"]
mod authoring_skill_update_tests;
