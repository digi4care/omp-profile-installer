//! Package-relative `extensions:` path validation and resolution.
//!
//! A profile package's `agent/config.yml` may list extension entries
//! relative to the package's `agent/` directory, so a package can ship
//! its own extensions in the payload without hardcoding install
//! locations. Every relative entry is validated against the package
//! tree — it must stay inside `agent/`, name an existing regular file,
//! and not be or traverse a symlink — and then resolved to the absolute
//! path of the copied file under the *target* agent directory.
//! Absolute entries are preserved unchanged. All of this happens during
//! planning, before any mutation, so a refused entry never leaves a
//! partial install behind.

use std::path::{Component, Path, PathBuf};

use yaml_edit::{Document, ScalarValue, Sequence};

use crate::error::{CliError, io_err};
use crate::fsx;
use crate::value::Value;

/// The config key holding the extension path list.
pub const EXTENSIONS_KEY: &str = "extensions";

/// One validated package-relative extension entry: where the source
/// lives in the package `agent/` tree and the absolute path the target
/// profile's config registers for it.
pub struct ResolvedExtension {
    /// Index into the package config's `extensions` sequence.
    pub index: usize,
    /// Normalized package-`agent`-relative path (forward slashes).
    pub rel: String,
    /// Absolute path inside the target agent directory the entry
    /// resolves to.
    pub target: PathBuf,
}

/// Validate every relative entry of the package config model's
/// `extensions` sequence and resolve it against the target agent
/// directory. Absolute entries are preserved unchanged and produce no
/// plan entries. The sequence shape itself fails closed: a non-sequence
/// `extensions` value or a non-string entry refuses the install instead
/// of being silently reinterpreted by the config merge.
pub fn resolve_package_extensions(
    package_agent_dir: &Path,
    agent_dir: &Path,
    package_model: &Value,
) -> Result<Vec<ResolvedExtension>, CliError> {
    let Value::Map(map) = package_model else {
        return Ok(Vec::new());
    };
    let Some(value) = map.get(EXTENSIONS_KEY) else {
        return Ok(Vec::new());
    };
    let Value::Seq(entries) = value else {
        return Err(CliError::Profile(format!(
            "refusing to install: profile package config '{EXTENSIONS_KEY}' must be a \
             sequence of extension paths; got {}",
            describe_value(value)
        )));
    };
    let mut plan = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Value::Str(raw) = entry else {
            return Err(CliError::Profile(format!(
                "refusing to install: profile package config '{EXTENSIONS_KEY}' entry \
                 {} must be a string path; got {}",
                index + 1,
                describe_value(entry)
            )));
        };
        if Path::new(raw).is_absolute() {
            continue;
        }
        let rel = normalize_package_rel(raw)?;
        validate_package_file(package_agent_dir, &rel, raw)?;
        plan.push(ResolvedExtension {
            index,
            target: agent_dir.join(&rel),
            rel,
        });
    }
    Ok(plan)
}

/// A short rendering of a model value's kind for shape diagnostics.
fn describe_value(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Int(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Str(_) => "a string",
        Value::Seq(_) => "a sequence",
        Value::Map(_) => "a mapping",
    }
}

/// The string entries of a config model's `extensions` key, in order.
/// A missing or null key yields an empty list; any other non-sequence
/// shape, or a non-string entry, is an error — silently reinterpreting
/// a hand-written config would risk rewriting entries the installer
/// does not own. `what` names the document in error messages.
pub fn extension_entries(model: &Value, what: &str) -> Result<Vec<String>, CliError> {
    let Value::Map(map) = model else {
        return Ok(Vec::new());
    };
    let Some(value) = map.get(EXTENSIONS_KEY) else {
        return Ok(Vec::new());
    };
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Seq(entries) => entries
            .iter()
            .enumerate()
            .map(|(index, entry)| match entry {
                Value::Str(text) => Ok(text.clone()),
                other => Err(CliError::Config(format!(
                    "{what}: '{EXTENSIONS_KEY}' entry {} must be a string path; got {}",
                    index + 1,
                    describe_value(other)
                ))),
            })
            .collect(),
        other => Err(CliError::Config(format!(
            "{what}: '{EXTENSIONS_KEY}' must be a sequence of extension paths; got {}",
            describe_value(other)
        ))),
    }
}

/// Apply an extension-list edit to a parsed config document, touching
/// only the `extensions` key: withdraw one occurrence of each entry
/// listed in `removals` (the first still present) and append the
/// entries in `additions` (in order). The installer owns only the
/// occurrences it registered, so a duplicate entry the user added
/// independently survives the withdrawal. Every other byte of the
/// document — comments, key order, unknown keys, unrelated values — is
/// preserved. The document's `extensions` shape is validated first
/// (fail closed) so a hand-written config the installer cannot safely
/// edit is refused instead of rewritten. Returns the new serialization.
pub fn edit_config_extensions(
    doc: &Document,
    model: &Value,
    removals: &[String],
    additions: &[String],
    what: &str,
) -> Result<String, CliError> {
    extension_entries(model, what)?;
    // Shape validation above ruled out a non-sequence value, so a
    // missing sequence means the key is absent or null — create it.
    match doc.get_sequence(EXTENSIONS_KEY) {
        Some(sequence) => {
            // Each `removals` item withdraws exactly one occurrence —
            // the first still present — never a set-wide filter, so a
            // duplicate the user added independently survives. The
            // values are re-collected after each removal so the indexes
            // of the remaining entries stay valid.
            for removal in removals {
                let values: Vec<_> = sequence.values().collect();
                let index = values.iter().position(|node| {
                    node.as_scalar().is_some_and(|scalar| {
                        ScalarValue::from_scalar(scalar).value() == removal.as_str()
                    })
                });
                if let Some(index) = index {
                    sequence.remove(index);
                }
            }
            for addition in additions {
                sequence.push(ScalarValue::string(addition));
            }
        }
        None => {
            // Register an empty block sequence and push the additions
            // into it instead of handing `set` a fully built value: a
            // built sequence is emitted compact-style, its dashes in
            // the key's own column, and a hand-added `  - item` line
            // then folds into the previous plain scalar instead of
            // parsing as a new entry. The placeholder goes through the
            // document's block-value layout, so the pushed entries
            // land at the standard indent under the key.
            let created = Sequence::new_pending_block();
            // `Document::set` creates the root mapping when the
            // document is still empty.
            match doc.as_mapping() {
                Some(mapping) => {
                    mapping.set(EXTENSIONS_KEY, created);
                }
                None => {
                    // False means the document has no root mapping to
                    // extend (e.g. a bare scalar document): refuse
                    // rather than silently dropping the registration.
                    if !doc.set(EXTENSIONS_KEY, created) {
                        return Err(CliError::Config(format!(
                            "{what}: cannot register '{EXTENSIONS_KEY}' entries — the \
                             document has no root mapping"
                        )));
                    }
                }
            }
            // The key was just set to a sequence, so the lookup cannot
            // miss; refuse rather than silently dropping the additions
            // if it somehow does.
            let Some(sequence) = doc.get_sequence(EXTENSIONS_KEY) else {
                return Err(CliError::Config(format!(
                    "{what}: cannot register '{EXTENSIONS_KEY}' entries — the created \
                     sequence is missing"
                )));
            };
            for addition in additions {
                sequence.push(ScalarValue::string(addition));
            }
        }
    }
    Ok(doc.to_string())
}

/// Rewrite the relative entries of the package config document's
/// `extensions` sequence to their resolved absolute paths, in place.
/// The resolved document is what merge reconciliation, candidate
/// publication, and full replacement all consume, so every config mode
/// registers the same absolute paths.
pub fn apply_resolution(doc: &Document, plan: &[ResolvedExtension]) -> Result<(), CliError> {
    let Some(sequence) = doc
        .as_mapping()
        .and_then(|mapping| mapping.get(EXTENSIONS_KEY))
        .and_then(|node| node.as_sequence().cloned())
    else {
        return Ok(());
    };
    for entry in plan {
        if !sequence.set(
            entry.index,
            ScalarValue::string(entry.target.to_string_lossy()),
        ) {
            return Err(CliError::Config(format!(
                "profile package config 'extensions' entry {} changed shape during \
                 extension path resolution",
                entry.index
            )));
        }
    }
    Ok(())
}

/// Lexically normalize a relative entry against the package `agent/`
/// root: `.` components drop out, `..` components pop — and a `..`
/// that would escape the root refuses the entry. The result must be a
/// plain forward-slash relative path safe to join under any root.
fn normalize_package_rel(raw: &str) -> Result<String, CliError> {
    let mut parts: Vec<&str> = Vec::new();
    for component in Path::new(raw).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let part = part.to_str().ok_or_else(|| {
                    CliError::Profile(format!(
                        "refusing to install: extension path '{raw}' is not valid UTF-8"
                    ))
                })?;
                parts.push(part);
            }
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(CliError::Profile(format!(
                        "refusing to install: extension path '{raw}' escapes the profile \
                         package agent directory"
                    )));
                }
            }
            // `is_absolute` already filtered rooted entries; a remaining
            // root or prefix would still escape the package.
            Component::RootDir | Component::Prefix(_) => {
                return Err(CliError::Profile(format!(
                    "refusing to install: extension path '{raw}' is not relative to the \
                     profile package agent directory"
                )));
            }
        }
    }
    let rel = parts.join("/");
    if !fsx::safe_rel(&rel) {
        return Err(CliError::Profile(format!(
            "refusing to install: extension path '{raw}' is not a safe relative path \
             inside the profile package agent directory"
        )));
    }
    Ok(rel)
}

/// Require `rel` to name an existing regular file below
/// `package_agent_dir`, walking each component with `symlink_metadata`
/// so a symlink anywhere along the entry — the file itself or a
/// directory it traverses — refuses the install instead of being
/// followed.
fn validate_package_file(package_agent_dir: &Path, rel: &str, raw: &str) -> Result<(), CliError> {
    let mut cursor = package_agent_dir.to_path_buf();
    let mut final_meta = None;
    for part in rel.split('/') {
        cursor.push(part);
        let meta = std::fs::symlink_metadata(&cursor).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CliError::Profile(format!(
                    "refusing to install: extension path '{raw}' does not exist in the \
                     profile package agent directory"
                ))
            } else {
                io_err(&cursor, err)
            }
        })?;
        if meta.file_type().is_symlink() {
            return Err(CliError::Profile(format!(
                "refusing to install: extension path '{raw}' is or traverses a symlink \
                 in the profile package agent directory"
            )));
        }
        final_meta = Some(meta);
    }
    if !final_meta
        .expect("a safe rel path has components")
        .is_file()
    {
        return Err(CliError::Profile(format!(
            "refusing to install: extension path '{raw}' is not a regular file in the \
             profile package agent directory"
        )));
    }
    Ok(())
}
