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
//! update with the whole target tree untouched; obsolete managed files
//! are removed only after they are verified unchanged, and unrelated
//! untracked files are preserved. A target directory without a manifest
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
    if let Some(kind) = dir_kind {
        if kind != EntryKind::Directory {
            return Err(CliError::Usage(format!(
                "refusing to install the authoring skill: {SKILL_DIR} already \
                 exists and is not a real directory; refusing to replace it"
            )));
        }
    }

    // A manifest marks a managed install. Anything other than a regular
    // file at the manifest path refuses rather than being silently
    // reinterpreted as an unmanaged target.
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
            Some(parse_installed_manifest(&bytes)?)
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

    if let Some(installed) = installed {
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
            if let Some(existing) = target_files.get(rel) {
                if existing != bytes {
                    refusals.push(format!(
                        "{SKILL_DIR}/{rel} is not managed by the installer and \
                         differs from the new payload; refusing to overwrite it"
                    ));
                }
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
        for (rel, bytes) in &files {
            let path = format!("{SKILL_DIR}/{rel}");
            match target_files.get(rel) {
                Some(existing) if existing == bytes => {
                    unchanged += 1;
                    out.push(format!("unchanged {path}"));
                }
                _ if dry_run => out.push(format!("would write {path}")),
                _ => {
                    pin.write_atomic(&path, bytes, None)
                        .map_err(|err| io_err(&root.join(&path), err))?;
                    written += 1;
                    out.push(format!("updated {path}"));
                }
            }
        }
        let mut removed = 0usize;
        for rel in &obsolete {
            // Obsolete managed file: verified unchanged in the preflight,
            // so removing it loses no local edits.
            let path = format!("{SKILL_DIR}/{rel}");
            if dry_run {
                out.push(format!("would remove {path}"));
            } else {
                pin.remove_file(&path)
                    .map_err(|err| io_err(&root.join(&path), err))?;
                removed += 1;
                out.push(format!("removed {path}"));
            }
        }
        // The manifest is written last so it never describes files that
        // are not on disk yet.
        if dry_run {
            out.push(format!("would write {manifest_rel}"));
        } else {
            pin.write_atomic(&manifest_rel, &manifest, None)
                .map_err(|err| io_err(&root.join(&manifest_rel), err))?;
            out.push(format!("wrote {manifest_rel}"));
        }
        if dry_run {
            out.push(format!(
                "dry-run: no changes made (update from {} to {version}: {} \
                 file(s) would be written, {} removed, {unchanged} unchanged)",
                installed.version,
                files.len() - unchanged + 1,
                obsolete.len()
            ));
        } else {
            out.push(format!(
                "updated the omp-profiles-skill skill from {} to {version} in \
                 {} ({written} written, {removed} removed, {unchanged} unchanged)",
                installed.version,
                target_dir.display()
            ));
        }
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
