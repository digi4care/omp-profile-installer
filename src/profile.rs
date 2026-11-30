//! Profile package discovery from source repositories.
//!
//! A source is either one profile package at its root (`config.yml` and
//! `agent/`) or a catalog containing `profiles/<name>/` packages.
//! Resolution and cache management live in `source.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value as Json;

use crate::error::{CliError, io_err};
use crate::fsx;
use crate::value::{self, Value};
use crate::yamlwork;

/// The profile catalog tree with every component beneath `tree_root`
/// validated as a real, non-symlink directory entry.
///
/// `tree_root` itself arrives canonicalized (local sources and validated
/// cache checkouts), but `profiles` beneath it could still be a planted
/// symlink. A symlinked component is rejected with an error — never followed —
/// so listing and lookup can never be redirected outside
/// the source tree. A missing component is not a symlink and passes
/// through; downstream callers handle absent trees as before.
fn checked_profiles_dir(tree_root: &Path) -> Result<PathBuf, CliError> {
    let dir = tree_root.join("profiles");
    if fsx::is_symlink(&dir) {
        return Err(CliError::Profile(format!(
            "profile catalog path {} is a symlink; refusing to follow it, \
             remove the link and retry",
            dir.display()
        )));
    }
    Ok(dir)
}
/// A source can be one root package or a `profiles/` catalog.
#[derive(Debug)]
enum SourceLayout {
    RootPackage,
    Catalog(PathBuf),
    Missing,
}

/// Identify a source layout without following a symlinked catalog path.
/// Repositories that contain both formats are ambiguous and fail closed.
/// A source still carrying the retired v0.3 layout (`topology.yml`
/// manifest or `topologies/` catalog) is rejected with migration guidance
/// rather than being misread as a new-layout or empty source.
fn source_layout(tree_root: &Path) -> Result<SourceLayout, CliError> {
    let catalog = checked_profiles_dir(tree_root)?;
    let has_catalog = match std::fs::symlink_metadata(&catalog) {
        Ok(metadata) if metadata.file_type().is_dir() => true,
        Ok(_) => {
            return Err(CliError::Profile(format!(
                "profile catalog path {} is not a directory",
                catalog.display()
            )));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(io_err(&catalog, err)),
    };
    let package_manifest = tree_root.join("config.yml");
    let has_root_package = match std::fs::symlink_metadata(&package_manifest) {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(io_err(&package_manifest, err)),
    };

    let retired_manifest = tree_root.join("topology.yml");
    let has_retired_manifest = match std::fs::symlink_metadata(&retired_manifest) {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(io_err(&retired_manifest, err)),
    };
    let retired_catalog = tree_root.join("topologies");
    let has_retired_catalog = match std::fs::symlink_metadata(&retired_catalog) {
        Ok(metadata) => metadata.file_type().is_dir() || metadata.file_type().is_symlink(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(io_err(&retired_catalog, err)),
    };
    if has_retired_manifest || has_retired_catalog {
        return Err(CliError::Profile(format!(
            "source root {} uses the retired 'topology.yml' manifest or \
             'topologies/' catalog layout; v0.4.0 renamed the package \
             manifest to 'config.yml' and the catalog directory to \
             'profiles/'; rename them and retry",
            tree_root.display()
        )));
    }

    match (has_root_package, has_catalog) {
        (true, true) => Err(CliError::Profile(format!(
            "source root {} contains both a root config.yml package and a \
             profiles/ catalog; refusing ambiguous source",
            tree_root.display()
        ))),
        (true, false) => Ok(SourceLayout::RootPackage),
        (false, true) => Ok(SourceLayout::Catalog(catalog)),
        (false, false) => Ok(SourceLayout::Missing),
    }
}

/// Whether a canonical local source contains either supported package layout.
pub fn has_source_layout(tree_root: &Path) -> Result<bool, CliError> {
    Ok(!matches!(source_layout(tree_root)?, SourceLayout::Missing))
}

/// `true` for names like `digital-product-studio` (lowercase slug).
fn is_slug(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn model_field<'a>(model: &'a Value, key: &str) -> Option<&'a Value> {
    match model {
        Value::Map(map) => map.get(key),
        _ => None,
    }
}

/// Parse `config.yml` of a package directory into the strict model.
pub fn profile_metadata(profile_dir: &Path) -> Result<Value, CliError> {
    let meta_path = profile_dir.join("config.yml");
    let meta = match std::fs::symlink_metadata(&meta_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::Profile(format!(
                "{} is missing",
                meta_path.display()
            )));
        }
        Err(err) => return Err(io_err(&meta_path, err)),
        Ok(meta) => meta,
    };
    if meta.file_type().is_symlink() {
        return Err(CliError::Profile(format!(
            "{} is a symlink; refusing to follow it",
            meta_path.display()
        )));
    }
    if !meta.file_type().is_file() {
        return Err(CliError::Profile(format!(
            "{} is not a regular file",
            meta_path.display()
        )));
    }
    let bytes = std::fs::read(&meta_path).map_err(|err| io_err(&meta_path, err))?;
    let doc = yamlwork::parse_config(&bytes, "profile package metadata")?;
    let model = yamlwork::migrated_model(&doc, "profile package metadata")?;
    Ok(model)
}

/// Resolve a profile package name to its directory inside a source root,
/// validating the slug, declared metadata name, and (optionally)
/// installability. A source may be a root-level package or a `profiles/`
/// catalog. Catalog/package directories are never followed through
/// symlinks.
pub fn find_profile(
    tree_root: &Path,
    name: &str,
    require_installable: bool,
) -> Result<PathBuf, CliError> {
    if !is_slug(name) {
        return Err(CliError::Usage(format!(
            "invalid profile package name '{name}': expected a simple slug like \
             'digital-product-studio'"
        )));
    }

    let (profile_dir, root_package) = match source_layout(tree_root)? {
        SourceLayout::RootPackage => (tree_root.to_path_buf(), true),
        SourceLayout::Catalog(profiles_dir) => {
            let profile_dir = profiles_dir.join(name);
            if fsx::is_symlink(&profile_dir) {
                return Err(CliError::Profile(format!(
                    "profile package '{name}' resolves to a symlinked directory ({}); \
                     refusing to follow it, remove the link and retry",
                    profile_dir.display()
                )));
            }
            let profile_dir = if !profile_dir.is_dir() {
                match profile_by_declared_name(&profiles_dir, name)? {
                    Some(dir) => dir,
                    None => {
                        return Err(CliError::Usage(format!(
                            "unknown profile package '{name}' (looked in {})",
                            profiles_dir.display()
                        )));
                    }
                }
            } else {
                profile_dir
            };
            (profile_dir, false)
        }
        SourceLayout::Missing => {
            return Err(CliError::Usage(format!(
                "unknown profile package '{name}': source {} contains neither a \
                 root config.yml package nor a profiles/ catalog",
                tree_root.display()
            )));
        }
    };
    let meta = profile_metadata(&profile_dir)?;
    // Accept exactly the name `list_profiles` displays for this source.
    // A root package has no directory slug to use as a fallback, so its
    // manifest must declare the package name explicitly.
    let declared = match model_field(&meta, "name") {
        Some(value) => value::display_metadata(Some(value)),
        None if root_package => String::new(),
        None => profile_dir
            .file_name()
            .and_then(|dir_name| dir_name.to_str())
            .unwrap_or_default()
            .to_string(),
    };
    if declared != name {
        return Err(CliError::Profile(format!(
            "profile package source declares name '{declared}', not '{name}'"
        )));
    }
    if require_installable && !matches!(model_field(&meta, "installable"), Some(Value::Bool(true)))
    {
        return Err(CliError::Usage(format!(
            "profile package '{name}' is not installable"
        )));
    }
    Ok(profile_dir)
}

/// Find the directory whose `config.yml` declares `name` in its `name`
/// metadata field — the fallback used by [`find_profile`] when no
/// directory is named exactly like the requested slug. Symlinked
/// directories are never followed and unparseable or nameless metadata is
/// skipped, mirroring [`list_profiles`]. Deterministically picks the
/// first match by directory name.
fn profile_by_declared_name(profiles_dir: &Path, name: &str) -> Result<Option<PathBuf>, CliError> {
    let entries = match std::fs::read_dir(profiles_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_err(profiles_dir, err)),
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_dir() && !fsx::is_symlink(path))
        .collect();
    dirs.sort();
    for dir in dirs {
        let Ok(meta) = profile_metadata(&dir) else {
            continue;
        };
        if let Some(value) = model_field(&meta, "name")
            && value::display_metadata(Some(value)) == name
        {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// All installable profile packages inside a source root, sorted by catalog
/// directory name. A root-level package yields exactly its declared
/// `(name, version, description)`. Catalog/package symlinks are never
/// followed; roots containing both layouts are rejected as ambiguous.
pub fn list_profiles(tree_root: &Path) -> Result<Vec<(String, String, String)>, CliError> {
    let mut results = Vec::new();
    let catalog = match source_layout(tree_root)? {
        SourceLayout::RootPackage => {
            let meta = profile_metadata(tree_root)?;
            if !matches!(model_field(&meta, "installable"), Some(Value::Bool(true))) {
                return Ok(results);
            }
            let name = meta_name(&meta);
            if !is_slug(&name) {
                return Err(CliError::Profile(format!(
                    "root config.yml must declare a valid slug name; found '{name}'"
                )));
            }
            let version = meta_version(&meta);
            results.push((
                name,
                if version.is_empty() {
                    "?".to_string()
                } else {
                    version
                },
                model_field(&meta, "description")
                    .map(|value| value::display_metadata(Some(value)))
                    .unwrap_or_default(),
            ));
            return Ok(results);
        }
        SourceLayout::Catalog(catalog) => catalog,
        SourceLayout::Missing => return Ok(results),
    };
    let entries = match std::fs::read_dir(&catalog) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(results),
        Err(err) => return Err(io_err(&catalog, err)),
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        // Symlinked entries are never followed: a planted link must not
        // redirect metadata reads outside the source tree.
        .filter(|path| path.is_dir() && !fsx::is_symlink(path))
        .collect();
    dirs.sort();
    for dir in dirs {
        let meta_path = dir.join("config.yml");
        if !meta_path.is_file() {
            continue;
        }
        let Ok(meta) = profile_metadata(&dir) else {
            continue;
        };
        if !matches!(model_field(&meta, "installable"), Some(Value::Bool(true))) {
            continue;
        }
        let fallback_name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = match model_field(&meta, "name") {
            Some(value) => value::display_metadata(Some(value)),
            None => fallback_name,
        };
        if name.is_empty() {
            continue;
        }
        let version = model_field(&meta, "version")
            .map(|v| value::display_metadata(Some(v)))
            .unwrap_or_else(|| "?".to_string());
        let description = model_field(&meta, "description")
            .map(|v| value::display_metadata(Some(v)))
            .unwrap_or_default();
        results.push((name, version, description));
    }
    Ok(results)
}

/// The metadata `name` field as a string.
pub fn meta_name(meta: &Value) -> String {
    model_field(meta, "name")
        .map(|v| value::display_metadata(Some(v)))
        .unwrap_or_default()
}

/// The metadata `version` field, rendered like Python's `str()`.
pub fn meta_version(meta: &Value) -> String {
    model_field(meta, "version")
        .map(|v| value::display_metadata(Some(v)))
        .unwrap_or_default()
}

/// Sorted `(relative, absolute)` pairs for every file under the profile
/// package's `agent/` overlay, `config.yml` included, rejecting symlinks
/// and unsafe relative paths.
///
/// The `agent/` root itself must be a real directory: a symlinked root is
/// rejected outright, and symlinks encountered during traversal are never
/// followed. Relative paths use forward slashes and must pass
/// [`fsx::safe_rel`]. Results are sorted by relative path so every caller
/// sees one deterministic order.
///
/// This is the shared listing behind [`source_agent_files`] and
/// [`crate::source::overlay_digest`]; the former drops `config.yml` (user
/// config, merged separately at install), the latter keeps it (config-only
/// edits must still change the drift fingerprint).
pub fn source_overlay_paths(profile_dir: &Path) -> Result<Vec<(String, PathBuf)>, CliError> {
    let agent_root = profile_dir.join("agent");
    if fsx::is_symlink(&agent_root) {
        return Err(CliError::Profile(format!(
            "profile package overlay root {} is a symlink; refusing to follow it, \
             remove the link and retry",
            agent_root.display()
        )));
    }
    if !agent_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut pending = vec![agent_root.clone()];
    let mut paths: Vec<PathBuf> = Vec::new();
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|err| io_err(&dir, err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_err(&dir, err))?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|err| io_err(&path, err))?;
            if file_type.is_symlink() {
                return Err(CliError::Profile(format!(
                    "profile package overlay contains an unsafe source path: {} \
                     (symlinks are not installable)",
                    path.strip_prefix(&agent_root)
                        .map(|rel| rel.display().to_string())
                        .unwrap_or_else(|_| path.display().to_string())
                )));
            }
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                paths.push(path);
            }
        }
    }
    // Sorting by absolute path sorts by relative path too: every entry
    // shares the `agent_root` prefix.
    paths.sort();
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        // Render the relative path the way Python's `as_posix()` did: OS
        // separators become '/', so a nested overlay validates identically
        // on every platform and `safe_rel` sees the same string everywhere.
        let rel_path = path.strip_prefix(&agent_root).unwrap_or(&path);
        let mut rel = String::new();
        for component in rel_path.components() {
            // File names that are not valid UTF-8 are rejected rather than
            // mangled: `rel` is the manifest key and drift-digest input, and
            // a lossy replacement could collapse two distinct files into
            // one entry.
            let part = component.as_os_str().to_str().ok_or_else(|| {
                CliError::Profile(format!(
                    "profile package overlay contains a non-UTF-8 file name, \
                     which cannot be addressed safely: {}",
                    path.display()
                ))
            })?;
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(part);
        }
        // `safe_rel` must see the POSIX-style relative path: it rejects
        // backslashes, which Python's `as_posix()`+`safe_rel` pair
        // rejected as well.
        if !fsx::safe_rel(&rel) {
            return Err(CliError::Profile(format!(
                "profile package overlay contains an unsafe source path: {rel}"
            )));
        }
        files.push((rel, path));
    }
    Ok(files)
}

/// Read every file under the profile package's `agent/` overlay (sorted,
/// with `config.yml` excluded), rejecting symlinks and unsafe relative
/// paths.
pub fn source_agent_files(profile_dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, CliError> {
    let mut files = BTreeMap::new();
    for (rel, path) in source_overlay_paths(profile_dir)? {
        if rel == yamlwork::CONFIG_NAME {
            continue;
        }
        let data = std::fs::read(&path).map_err(|err| io_err(&path, err))?;
        files.insert(rel, data);
    }
    Ok(files)
}

/// Manifest `profile` string field (the installed profile package name)
/// for comparisons. Manifests written before v0.4.0 record the package as
/// `topology`; that legacy spelling is read here so pre-upgrade installs
/// keep comparing correctly, and the next install rewrites the manifest
/// with the current key.
pub fn manifest_profile(manifest: &Json) -> Option<&str> {
    manifest
        .get("profile")
        .or_else(|| manifest.get("topology"))
        .and_then(Json::as_str)
}
