//! Installer state: XDG state isolation, the per-agent ownership manifest,
//! and the manifest's config-value encoding.
//!
//! State lives under `$XDG_STATE_HOME/omp-profile` (fallback
//! `~/.local/state/omp-profile`), keyed by percent-encoded resolved agent
//! directory, never inside the target agent directory or the repository.
//! Installer v0.4 renamed the state namespace from `omp-topology`:
//! read-only access serves a legacy `omp-topology` directory in place,
//! the first mutating access migrates it wholesale (contents and
//! permissions intact), and the installer refuses to guess when both
//! namespaces exist, never overwriting either.
//!
//! The manifest format is unchanged from installer v0.1/v0.2: version 1,
//! `files` maps relative paths to SHA-256 hex digests, and `config` records
//! `prior`/`installed` leaf values keyed by JSON-encoded path arrays. Legacy
//! single-root manifests (no `skills_dir`/`skills_files`) remain readable.
//! Two optional top-level config-mode keys extend the bookkeeping:
//! `config_link_merge` marks a config link identity that a merge run
//! recorded together with merge ownership (candidate-mode updates record
//! the identity without it), and `config_replace` holds the verbatim
//! pre-replacement config for restore on remove; both carry forward across
//! non-replacing updates until remove resolves them.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_encode};
use serde_json::{Map, Value as Json};

use crate::anchored::{EntryKind, RootFd};
use crate::error::{CliError, io_err};
use crate::fsx;
use crate::value::{self, Value};

/// Ownership manifest format version written by this installer.
pub const MANIFEST_VERSION: u64 = 1;

/// State directory name below the XDG state base.
const STATE_DIR_NAME: &str = "omp-profile";

/// Pre-0.4 state directory name, migrated once into [`STATE_DIR_NAME`].
const LEGACY_STATE_DIR_NAME: &str = "omp-topology";

/// Percent-encoding set matching Python's `urllib.parse.quote(safe="")`:
/// everything except RFC 3986 unreserved characters is escaped.
const PYTHON_QUOTE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

#[cfg(test)]
thread_local! {
    static TEST_STATE_HOME: std::cell::RefCell<Option<PathBuf>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(test)]
pub(crate) fn with_state_home_for_test<T>(state_home: &Path, run: impl FnOnce() -> T) -> T {
    let previous = TEST_STATE_HOME.with(|current| current.replace(Some(state_home.to_path_buf())));
    struct RestoreStateHome(Option<PathBuf>);
    impl Drop for RestoreStateHome {
        fn drop(&mut self) {
            TEST_STATE_HOME.with(|current| {
                current.replace(self.0.take());
            });
        }
    }
    let _restore = RestoreStateHome(previous);
    run()
}

/// The state root for this machine, refusing to live inside the repository.
///
/// Resolution is read-only: it never creates, renames, or removes
/// anything. While only the pre-0.4 `omp-topology` directory exists it is
/// served in place; the one-time rename into the `omp-profile` namespace
/// is a mutation and runs only on the mutating path
/// ([`migrate_state_root`]).
pub fn state_root(repo_root: &Path) -> Result<PathBuf, CliError> {
    StateRoots::resolve(&state_base()?, repo_root)?.read_root()
}

/// The state root for a mutating operation: a legacy `omp-topology`
/// state directory is migrated into the `omp-profile` namespace first
/// when needed (see [`StateRoots::migrate`]).
pub fn migrate_state_root(repo_root: &Path) -> Result<PathBuf, CliError> {
    let roots = StateRoots::resolve(&state_base()?, repo_root)?;
    roots.migrate()?;
    Ok(roots.root)
}

/// Re-root a state path computed while the pre-0.4 legacy root was
/// still served onto the root a mutating command now uses.
///
/// Lock acquisition migrates the legacy namespace, so a manifest path
/// computed before the lock no longer matches paths recomputed after
/// it; rebasing keeps ownership comparisons and descriptor-relative
/// removals consistent. This is read-only: the migration itself already
/// ran on the mutating path, and a path already under the served root
/// is returned unchanged. Errors when `path` is outside both state
/// namespaces, exactly like the manifest readers that re-root it.
pub fn rebase_state_path(path: &Path, repo_root: &Path) -> Result<PathBuf, CliError> {
    let roots = StateRoots::resolve(&state_base()?, repo_root)?;
    let rel = roots.relative_to_root(path)?;
    Ok(roots.read_root()?.join(rel))
}

/// Whether two caller-computed state paths name the same entry,
/// tolerating one having been derived while the pre-0.4 legacy root was
/// still served: both are re-rooted onto the current namespace before
/// comparing. A path outside the state namespaces matches nothing but
/// itself.
pub fn same_state_path(a: &Path, b: &Path, repo_root: &Path) -> Result<bool, CliError> {
    if a == b {
        return Ok(true);
    }
    let roots = StateRoots::resolve(&state_base()?, repo_root)?;
    let rebase = |path: &Path| {
        roots
            .relative_to_root(path)
            .ok()
            .map(|rel| roots.root.join(rel))
    };
    Ok(match (rebase(a), rebase(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    })
}

/// The XDG state base for this machine.
fn state_base() -> Result<PathBuf, CliError> {
    #[cfg(test)]
    if let Some(base) = TEST_STATE_HOME.with(|current| current.borrow().clone()) {
        return Ok(base);
    }
    match std::env::var_os("XDG_STATE_HOME") {
        Some(xdg) if !xdg.is_empty() => Ok(fsx::expanduser(Path::new(&xdg))),
        _ => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".local").join("state"))
            .ok_or_else(|| {
                CliError::Usage(
                    "neither XDG_STATE_HOME nor HOME is set; export one to a \
                     private location outside the repository"
                        .to_string(),
                )
            }),
    }
}

/// The current and pre-0.4 legacy state roots below one XDG base, with
/// the in-repository refusals already applied.
struct StateRoots {
    /// The current `omp-profile` state root.
    root: PathBuf,
    /// The legacy `omp-topology` state root. Only its parent is resolved:
    /// the entry itself is inspected lexically, so a symlink or other
    /// non-directory object is refused instead of being followed to a
    /// target that a migration would then move.
    legacy: PathBuf,
}

impl StateRoots {
    /// Resolve both roots below `base`, refusing any state directory that
    /// lies inside the repository.
    fn resolve(base: &Path, repo_root: &Path) -> Result<StateRoots, CliError> {
        let root = fsx::resolve_loose(&base.join(STATE_DIR_NAME));
        let repo = fsx::resolve_loose(repo_root);
        if root == repo || root.starts_with(&repo) {
            return Err(CliError::Usage(format!(
                "refusing to use state directory '{}': it lies inside the \
                 installer checkout; set XDG_STATE_HOME to a private \
                 location outside the repository",
                root.display()
            )));
        }
        // Resolve only the base: canonicalizing the full legacy path
        // would follow a symlinked `omp-topology` entry, and the refusal
        // and migration below must judge the entry itself, never its
        // target.
        let legacy = fsx::resolve_loose(base).join(LEGACY_STATE_DIR_NAME);
        if legacy == repo || legacy.starts_with(&repo) {
            // The legacy path can only lie inside the repository when it
            // *is* the repository (or part of it); renaming it away would
            // destroy the checkout, so refuse instead of migrating.
            return Err(CliError::Usage(format!(
                "refusing to migrate legacy state directory '{}': it lies \
                 inside this installer checkout; set XDG_STATE_HOME to a \
                 private location outside the repository",
                legacy.display()
            )));
        }
        Ok(StateRoots { root, legacy })
    }

    /// The state root a read-only caller uses, without modifying anything
    /// on disk: the legacy root in place while it is the only namespace,
    /// the current root otherwise. Both namespaces existing at once fails
    /// closed exactly like the mutating path.
    fn read_root(&self) -> Result<PathBuf, CliError> {
        match std::fs::symlink_metadata(&self.legacy) {
            Ok(meta) => {
                Self::refuse_non_directory(&self.legacy, &meta)?;
                match std::fs::symlink_metadata(&self.root) {
                    Ok(_) => {
                        // A concurrent first migration may have renamed
                        // the legacy directory into the current root
                        // between the checks above: the root seen now
                        // then holds the migrated namespace, not a
                        // second state directory. Accept that completion
                        // only when the legacy entry is truly gone; a
                        // legacy entry that still exists is a genuine
                        // two-namespace collision and stays fail-closed.
                        match std::fs::symlink_metadata(&self.legacy) {
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                Ok(self.root.clone())
                            }
                            _ => Err(self.collision()),
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        Ok(self.legacy.clone())
                    }
                    Err(err) => Err(io_err(&self.root, err)),
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(self.root.clone()),
            Err(err) => Err(io_err(&self.legacy, err)),
        }
    }

    /// One-time, conservative migration of the pre-0.4 `omp-topology`
    /// state directory into the `omp-profile` namespace.
    ///
    /// A same-parent rename moves the directory atomically with its
    /// contents and permissions intact. When both namespaces already
    /// exist, or the legacy path is not a plain directory (a symlink or
    /// other non-directory object is never followed or moved), the
    /// migration fails with an actionable error and neither directory is
    /// modified.
    fn migrate(&self) -> Result<(), CliError> {
        let legacy_meta = match std::fs::symlink_metadata(&self.legacy) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(io_err(&self.legacy, err)),
        };
        Self::refuse_non_directory(&self.legacy, &legacy_meta)?;
        match std::fs::symlink_metadata(&self.root) {
            Ok(_) => {
                // A concurrent first migration may have completed the
                // rename between the legacy check above and this one:
                // the current root then holds the migrated namespace,
                // not a second state directory — the same race the
                // rename error path below accepts. Accept that
                // completion only when the legacy entry is truly gone;
                // a legacy entry that still exists is a genuine
                // two-namespace collision and stays fail-closed.
                match std::fs::symlink_metadata(&self.legacy) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    _ => Err(self.collision()),
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::rename(&self.legacy, &self.root) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        // A concurrent first migration may have completed
                        // between the checks above and the rename: the
                        // legacy directory is gone and the current root
                        // holds its contents. That is indistinguishable
                        // from having won the race, so accept it instead
                        // of failing spuriously. Every other outcome —
                        // including the current root appearing while the
                        // legacy directory still exists — stays a
                        // fail-closed error; nothing is overwritten.
                        let legacy_gone = matches!(
                            std::fs::symlink_metadata(&self.legacy),
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound
                        );
                        if legacy_gone && std::fs::symlink_metadata(&self.root).is_ok() {
                            return Ok(());
                        }
                        Err(CliError::Usage(format!(
                            "could not migrate legacy state directory '{}' to '{}': \
                             {err}; no data was modified — move the directory \
                             manually, then retry",
                            self.legacy.display(),
                            self.root.display()
                        )))
                    }
                }
            }
            Err(err) => Err(io_err(&self.root, err)),
        }
    }

    /// Refuse a legacy entry that is not a plain directory; it is never
    /// followed or moved.
    fn refuse_non_directory(path: &Path, meta: &std::fs::Metadata) -> Result<(), CliError> {
        if meta.file_type().is_dir() {
            return Ok(());
        }
        Err(CliError::Usage(format!(
            "refusing to use legacy state at '{}': it is not a plain \
             directory (a symlink or other non-directory object is never \
             followed or moved); move it aside or migrate it manually, \
             then retry",
            path.display()
        )))
    }

    /// The fail-closed error for both namespaces existing at once; the
    /// two cannot be merged automatically and neither is modified.
    fn collision(&self) -> CliError {
        CliError::Usage(format!(
            "both the legacy state directory '{}' and the current state \
             directory '{}' exist; the installer state namespace moved from \
             'omp-topology' to 'omp-profile' and the two cannot be merged \
             automatically; no data was modified — move or merge one of the \
             directories manually, then retry",
            self.legacy.display(),
            self.root.display()
        ))
    }

    /// Strip the state-root prefix from a caller-computed path, accepting
    /// paths derived from either the current root or the legacy root: the
    /// caller computed the path from [`state_root`], which serves the
    /// legacy root in place until a mutating operation migrates it, and
    /// the migration rename moves every legacy-rooted path under the
    /// current root.
    fn relative_to_root<'a>(&self, path: &'a Path) -> Result<&'a Path, CliError> {
        if let Ok(rel) = path.strip_prefix(&self.root) {
            return Ok(rel);
        }
        if let Ok(rel) = path.strip_prefix(&self.legacy) {
            return Ok(rel);
        }
        Err(CliError::Manifest(format!(
            "ownership manifest '{}' is outside the state root '{}'",
            path.display(),
            self.root.display()
        )))
    }
}

/// The per-agent state directory, keyed by percent-encoded resolved path.
///
/// The raw path bytes are encoded (not a lossy string rendering), so every
/// distinct agent directory maps to a distinct key; for valid UTF-8 paths
/// the result is byte-identical to Python's
/// `urllib.parse.quote(os.fspath(agent_dir), safe="")`, keeping manifests
/// written by the previous installer reachable.
pub fn agent_state_dir(agent_dir: &Path, repo_root: &Path) -> Result<PathBuf, CliError> {
    let key = percent_encode(agent_dir.as_os_str().as_bytes(), PYTHON_QUOTE).to_string();
    Ok(state_root(repo_root)?.join(key))
}

pub fn manifest_path(agent_dir: &Path, repo_root: &Path) -> Result<PathBuf, CliError> {
    Ok(agent_state_dir(agent_dir, repo_root)?.join("manifest.json"))
}

/// Which ownership manifest an install alias owns.
///
/// The first alias targeting an agent directory keeps the legacy
/// per-agent `manifest.json` (the only manifest that existed before
/// multiple aliases per directory were supported, so every pre-existing
/// registry entry owns it). Every additional alias for the same
/// directory owns a per-alias manifest, so aliases never share
/// ownership state and update/remove of one alias cannot touch another
/// alias's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestSlot {
    /// The legacy per-agent `manifest.json`.
    Legacy,
    /// The install ID's own `manifests/<install-id>.json`.
    PerAlias,
}

/// The per-install-ID ownership manifest path for `alias` (the install
/// ID): `<agent-state-dir>/manifests/<alias>.json`. The registry install
/// ID grammar (`registry::validate_alias`: `[a-z0-9][a-z0-9-]{0,63}`)
/// makes the file name a safe single path component.
pub fn alias_manifest_path(
    agent_dir: &Path,
    repo_root: &Path,
    alias: &str,
) -> Result<PathBuf, CliError> {
    Ok(agent_state_dir(agent_dir, repo_root)?
        .join("manifests")
        .join(format!("{alias}.json")))
}

/// The ownership-manifest path an install ID owns under `slot`.
pub fn manifest_path_for_slot(
    agent_dir: &Path,
    repo_root: &Path,
    alias: &str,
    slot: ManifestSlot,
) -> Result<PathBuf, CliError> {
    match slot {
        ManifestSlot::Legacy => manifest_path(agent_dir, repo_root),
        ManifestSlot::PerAlias => alias_manifest_path(agent_dir, repo_root, alias),
    }
}

/// Load and validate the ownership manifest; `None` when none exists.
/// Symlinks and any existing non-regular object are rejected rather than
/// followed or silently treated as absent. The `config` ownership section
/// is strictly validated too: a malformed section fails closed instead of
/// decoding as "no recorded values", which remove/update would otherwise
/// read as license to clobber user config.
pub fn load_manifest(agent_dir: &Path, repo_root: &Path) -> Result<Option<Json>, CliError> {
    let path = manifest_path(agent_dir, repo_root)?;
    load_manifest_at(&path, repo_root)
}

/// [`load_manifest`] for an explicit manifest path (a per-alias manifest
/// or the legacy default). The path must live under the XDG state root;
/// a path derived while the pre-0.4 legacy root was still in place is
/// remapped onto the current root, so a migration earlier in the same
/// command does not strand the caller.
pub fn load_manifest_at(path: &Path, repo_root: &Path) -> Result<Option<Json>, CliError> {
    let roots = StateRoots::resolve(&state_base()?, repo_root)?;
    let root_path = roots.read_root()?;
    let rel = roots.relative_to_root(path)?.to_string_lossy().into_owned();
    // Pin the state root with the no-symlink-root policy: the agent
    // directory is a configured root, so a symlink swapped in at it
    // fails closed here instead of redirecting the manifest read.
    let pin = |root_path: &Path| -> Result<Option<RootFd>, CliError> {
        match RootFd::open_strict_root(root_path).map_err(|err| io_err(root_path, err))? {
            crate::anchored::StrictRoot::Pinned(root) => Ok(Some(root)),
            crate::anchored::StrictRoot::Absent => Ok(None),
            crate::anchored::StrictRoot::Symlink => Err(CliError::Profile(format!(
                "refusing to continue: the state directory '{}' is a symlink",
                root_path.display()
            ))),
        }
    };
    let root = match pin(&root_path)? {
        Some(root) => Some(root),
        None => {
            // A concurrent first migration can rename the legacy root
            // into the current namespace between selecting the served
            // root above and pinning it: the pin then finds the legacy
            // root absent even though the migrated manifest now lives
            // under the current root, and treating that as "no manifest"
            // would read recorded ownership as absent. That one
            // disappearance re-resolves and retries the pin once; a
            // persistent absence (the re-resolved root is the same
            // path) stays genuine absence, a re-resolve that finds both
            // namespaces errors fail-closed, and the retried pin keeps
            // the symlink refusal — the retry never loops.
            let retry_path = StateRoots::resolve(&state_base()?, repo_root)?.read_root()?;
            if retry_path == root_path {
                None
            } else {
                pin(&retry_path)?
            }
        }
    };
    let Some(root) = root else {
        return Ok(None);
    };
    match root.kind(&rel).map_err(|err| io_err(path, err))? {
        None => return Ok(None),
        Some(EntryKind::Symlink) => {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' is a symlink and will not be followed",
                path.display()
            )));
        }
        Some(EntryKind::File) => {}
        Some(_) => {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' exists but is not a regular file",
                path.display()
            )));
        }
    }
    // The descriptor is re-walked with `O_NOFOLLOW` at use time, so a
    // swapped-in link or a retargeted state root fails closed instead of
    // being followed.
    let bytes = root
        .read_file(&rel)
        .map_err(|err| io_err(path, err))?
        .ok_or_else(|| io_err(path, std::io::Error::from(std::io::ErrorKind::NotFound)))?;
    let text = String::from_utf8(bytes).map_err(|err| {
        CliError::Manifest(format!(
            "ownership manifest '{}' is unreadable: {err}",
            path.display()
        ))
    })?;
    let data: Json = serde_json::from_str(&text).map_err(|err| {
        CliError::Manifest(format!(
            "ownership manifest '{}' is unreadable: {err}",
            path.display()
        ))
    })?;
    if data.get("version").and_then(Json::as_u64) != Some(MANIFEST_VERSION) {
        return Err(CliError::Manifest(format!(
            "ownership manifest '{}' has unsupported version {}",
            path.display(),
            data.get("version")
                .map(|version| version.to_string())
                .unwrap_or_else(|| "none".to_string())
        )));
    }
    validate_config(&data, path)?;
    validate_config_modes(&data, path)?;
    validate_symlinks(&data, path)?;
    validate_preexisting(&data, path)?;
    Ok(Some(data))
}

/// Reject malformed config-mode bookkeeping rather than letting it decode
/// as absence. `config_candidate_sha256` must be a string, and
/// `config_replace` must be an object whose `replaced_sha256` is a string
/// and whose `backup_text` is either a string or JSON null — the shapes
/// the installer writes for candidate and replace modes.
fn validate_config_modes(manifest: &Json, path: &Path) -> Result<(), CliError> {
    if let Some(hash) = manifest.get("config_candidate_sha256")
        && !hash.is_string()
    {
        return Err(CliError::Manifest(format!(
            "ownership manifest '{}' has a malformed 'config_candidate_sha256' \
             section: expected a string",
            path.display()
        )));
    }
    if let Some(replace) = manifest.get("config_replace") {
        let malformed = CliError::Manifest(format!(
            "ownership manifest '{}' has a malformed 'config_replace' \
             section: expected {{\"replaced_sha256\": <string>, \
             \"backup_text\": <string|null>}}",
            path.display()
        ));
        let Json::Object(fields) = replace else {
            return Err(malformed);
        };
        if !fields.get("replaced_sha256").is_some_and(Json::is_string) {
            return Err(malformed);
        }
        match fields.get("backup_text") {
            Some(Json::Null) | Some(Json::String(_)) => {}
            _ => return Err(malformed),
        }
    }
    Ok(())
}

/// Reject a malformed `preexisting` section rather than letting it
/// decode as absence. The section must be an array of safe relative
/// string paths, each one already recorded as a key under `files` —
/// exactly the shape the installer writes when it adopts a byte-identical
/// file behind a supported main->profile link. Anything else (a
/// non-array section, non-string or unsafe-path entries, or keys with no
/// matching `files` record) fails closed before any command mutates
/// state; manifests without the section (written before adoption
/// existed) stay valid.
fn validate_preexisting(manifest: &Json, path: &Path) -> Result<(), CliError> {
    let Some(items) = manifest.get("preexisting") else {
        return Ok(());
    };
    let entries = items.as_array().ok_or_else(|| {
        CliError::Manifest(format!(
            "ownership manifest '{}' has a malformed 'preexisting' \
             section: expected an array of relative paths",
            path.display()
        ))
    })?;
    for item in entries {
        let Some(rel) = item.as_str() else {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' has a malformed 'preexisting' \
                 entry: expected a string",
                path.display()
            )));
        };
        if !fsx::safe_rel(rel) {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' has an unsafe 'preexisting' \
                 entry: {rel}",
                path.display()
            )));
        }
        let recorded = manifest
            .get("files")
            .and_then(Json::as_object)
            .is_some_and(|files| files.contains_key(rel));
        if !recorded {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' has an extraneous 'preexisting' \
                 entry '{rel}' with no matching 'files' record",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Reject malformed recorded main->profile link identities rather than
/// letting them decode as absence; each entry must be a full valid
/// identity (profile-visible path, target, content hash).
fn validate_symlinks(manifest: &Json, path: &Path) -> Result<(), CliError> {
    let Some(links) = manifest.get("symlinks") else {
        return Ok(());
    };
    let entries = links.as_object().ok_or_else(|| {
        CliError::Manifest(format!(
            "ownership manifest '{}' has a malformed 'symlinks' section: \
             expected an object",
            path.display()
        ))
    })?;
    for (rel, identity) in entries {
        if crate::symlinks::identity_from_json(identity).is_err() {
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' has a malformed 'symlinks[{rel}]' \
                 entry",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Reject malformed `config` section rather than letting it decode as
/// absence. Each section (`prior`, `installed`) must be an object keyed by
/// JSON-encoded string-path arrays (Python's `json.dumps(list(parts))`,
/// either separator spelling) whose entries are exactly
/// `{"absent": true}` or `{"value": <json>}` — the shapes
/// [`encode_values`] writes. Legacy manifests (installer v0.1/v0.2) also
/// record a top-level `config.file_existed` boolean; the value is obsolete
/// (the current installer never reads it), but the boolean form is
/// accepted, while a non-boolean `file_existed` fails closed like any
/// other malformed field. An absent `config` (legacy or freshly seeded
/// manifests) stays valid; anything else fails closed.
fn validate_config(manifest: &Json, path: &Path) -> Result<(), CliError> {
    let Some(config) = manifest.get("config") else {
        return Ok(());
    };
    let sections = config.as_object().ok_or_else(|| {
        CliError::Manifest(format!(
            "ownership manifest '{}' has a malformed 'config' section: \
             expected an object",
            path.display()
        ))
    })?;
    for (section, entries) in sections {
        // The legacy `file_existed` bookkeeping key is no longer used; its
        // boolean form is accepted, anything else fails closed.
        if section == "file_existed" {
            if entries.is_boolean() {
                continue;
            }
            return Err(CliError::Manifest(format!(
                "ownership manifest '{}' has a malformed \
                 'config.file_existed' value: expected a boolean",
                path.display()
            )));
        }
        let entries = entries.as_object().ok_or_else(|| {
            CliError::Manifest(format!(
                "ownership manifest '{}' has a malformed 'config.{section}' \
                 section: expected an object",
                path.display()
            ))
        })?;
        for (key, entry) in entries {
            serde_json::from_str::<Vec<String>>(key).map_err(|_| {
                CliError::Manifest(format!(
                    "ownership manifest '{}' has a malformed \
                     'config.{section}' key: {key}",
                    path.display()
                ))
            })?;
            let malformed = CliError::Manifest(format!(
                "ownership manifest '{}' has a malformed \
                 'config.{section}[{key}]' entry",
                path.display()
            ));
            let Json::Object(fields) = entry else {
                return Err(malformed);
            };
            let well_formed = fields.len() == 1
                && (fields.get("absent") == Some(&Json::Bool(true))
                    || fields.contains_key("value"));
            if !well_formed {
                return Err(malformed);
            }
        }
    }
    Ok(())
}

/// Canonical manifest bytes: sorted keys, two-space indent, trailing
/// newline — identical to the previous installer's serialization.
pub fn serialize_manifest(manifest: &Json) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(manifest)
        .expect("manifest serialization cannot fail: JSON value tree");
    text.push('\n');
    text.into_bytes()
}

/// Write the manifest with owner-only permissions. The state root is
/// pinned once and the write is descriptor-relative below it, so a
/// swapped-in symlink inside the state tree fails closed instead of being
/// followed.
#[cfg(test)]
pub fn write_manifest(agent_dir: &Path, repo_root: &Path, manifest: &Json) -> Result<(), CliError> {
    let path = manifest_path(agent_dir, repo_root)?;
    write_manifest_at(&path, repo_root, manifest)
}

/// [`write_manifest`] for an explicit manifest path (a per-alias manifest
/// or the legacy default). The path must live under the XDG state root;
/// missing parents (e.g. the per-alias `manifests/` directory) are
/// created owner-only. A manifest write is a mutation: a legacy
/// `omp-topology` root is migrated first, and a path the caller computed
/// while the legacy root was still in place is remapped onto the
/// migrated root.
pub fn write_manifest_at(path: &Path, repo_root: &Path, manifest: &Json) -> Result<(), CliError> {
    let roots = StateRoots::resolve(&state_base()?, repo_root)?;
    roots.migrate()?;
    let rel = roots.relative_to_root(path)?.to_string_lossy().into_owned();
    let root =
        RootFd::open_or_create_private(&roots.root).map_err(|err| io_err(&roots.root, err))?;
    root.write_private(&rel, &serialize_manifest(manifest))
        .map_err(|err| io_err(path, err))
}

/// Encode leaf values for the manifest: `None` records `{"absent": true}`,
/// `Some` records `{"value": <json>}`.
pub fn encode_values(values: &BTreeMap<Vec<String>, Option<Value>>) -> Map<String, Json> {
    let mut encoded = Map::new();
    for (parts, value) in values {
        // Key format matches Python's `json.dumps(list(parts))`, including
        // the ", " separator, so manifests stay byte-stable across the port.
        let keys: Vec<String> = parts
            .iter()
            .map(|part| serde_json::to_string(part).expect("string serialization cannot fail"))
            .collect();
        let key = format!("[{}]", keys.join(", "));
        let entry = match value {
            None => serde_json::json!({ "absent": true }),
            Some(value) => serde_json::json!({ "value": to_json(value) }),
        };
        encoded.insert(key, entry);
    }
    encoded
}

/// Decode manifest-encoded leaf values back to the strict model.
pub fn decode_values(encoded: &Json) -> BTreeMap<Vec<String>, Option<Value>> {
    let mut decoded = BTreeMap::new();
    let Some(map) = encoded.as_object() else {
        return decoded;
    };
    for (key, entry) in map {
        let Ok(parts) = serde_json::from_str::<Vec<String>>(key) else {
            continue;
        };
        let value = match entry.get("absent") {
            Some(absent) if absent.as_bool() == Some(true) => None,
            _ => entry.get("value").map(value::from_json),
        };
        decoded.insert(parts, value);
    }
    decoded
}

fn to_json(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(*flag),
        Value::Int(number) => Json::from(*number),
        Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(Json::Number)
            .unwrap_or(Json::Null),
        Value::Str(text) => Json::String(text.clone()),
        Value::Seq(items) => Json::Array(items.iter().map(to_json).collect()),
        Value::Map(map) => {
            let mut converted = Map::new();
            for (key, item) in map {
                converted.insert(key.clone(), to_json(item));
            }
            Json::Object(converted)
        }
    }
}
