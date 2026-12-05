//! External skills-root registration in the active config's
//! `skills.customDirectories` list (`install --extra-skills-dir`).
//!
//! Mirrors the extension-registration machinery in `extensions.rs`,
//! one mapping level deeper: the key lives under the `skills` mapping
//! instead of at the document root. The installer owns only the
//! entries it appended (recorded per install in the ownership
//! manifest's `config_skill_dirs`); package-declared and user entries
//! are preserved by every config mode.

use std::collections::BTreeSet;
use std::path::Path;

use yaml_edit::{Document, Mapping, ScalarValue, Sequence};

use crate::error::CliError;
use crate::fsx;
use crate::value::Value;

/// The config key whose mapping holds the skills-directory list.
pub const SKILLS_KEY: &str = "skills";
/// The list key under `skills` that OMP reads external skills roots
/// from.
pub const CUSTOM_DIRECTORIES_KEY: &str = "customDirectories";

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

/// The string entries of a config model's `skills.customDirectories`
/// key, in order. A missing `skills` mapping, a missing key, or a null
/// value yields an empty list; any other non-sequence shape, or a
/// non-string entry, is an error — silently reinterpreting a
/// hand-written config would risk rewriting entries the installer does
/// not own. `what` names the document in error messages.
pub fn custom_dir_entries(model: &Value, what: &str) -> Result<Vec<String>, CliError> {
    let Value::Map(map) = model else {
        return Ok(Vec::new());
    };
    let Some(skills) = map.get(SKILLS_KEY) else {
        return Ok(Vec::new());
    };
    let skills_map = match skills {
        Value::Null => return Ok(Vec::new()),
        Value::Map(skills_map) => skills_map,
        other => {
            return Err(CliError::Config(format!(
                "{what}: '{SKILLS_KEY}' must be a mapping; got {}",
                describe_value(other)
            )));
        }
    };
    let Some(value) = skills_map.get(CUSTOM_DIRECTORIES_KEY) else {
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
                    "{what}: '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' entry {} must be a \
                     string path; got {}",
                    index + 1,
                    describe_value(other)
                ))),
            })
            .collect(),
        other => Err(CliError::Config(format!(
            "{what}: '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' must be a sequence of \
             directory paths; got {}",
            describe_value(other)
        ))),
    }
}

/// Validate and normalize `--extra-skills-dir` values: expand a
/// leading `~`, reject relative paths, resolve the longest existing
/// ancestor (a missing final directory is accepted — OMP discovers
/// skills in the root only when it exists, and the installer never
/// creates it), and deduplicate preserving first-seen order. Pure
/// validation with no side effects, so callers can run it both before
/// the registry lock and again under it.
pub fn validate_extra_skills_dirs(raw: &[String]) -> Result<Vec<String>, CliError> {
    let mut seen = BTreeSet::new();
    let mut validated = Vec::new();
    for value in raw {
        let expanded = fsx::expanduser(Path::new(value));
        if !expanded.is_absolute() {
            return Err(CliError::Usage(format!(
                "refusing to install: --extra-skills-dir '{value}' is not an absolute \
                 path; pass an absolute path or a ~-prefixed path"
            )));
        }
        let resolved = fsx::resolve_loose(&expanded);
        let text = resolved.to_str().ok_or_else(|| {
            CliError::Usage(format!(
                "--extra-skills-dir '{value}' resolves to '{resolved:?}', which is not \
                 valid UTF-8; refusing to persist a lossy rendering of it"
            ))
        })?;
        if seen.insert(text.to_string()) {
            validated.push(text.to_string());
        }
    }
    Ok(validated)
}

/// `true` when the semantic document holds a non-empty `skills`
/// mapping. Paired with a missing concrete `skills` mapping in the
/// document, the mapping is live only through a YAML merge key or
/// alias, and a concrete replacement would shadow keys the concrete
/// document does not show.
fn model_has_skills_mapping(model: &Value) -> bool {
    match model {
        Value::Map(map) => {
            matches!(map.get(SKILLS_KEY), Some(Value::Map(skills)) if !skills.is_empty())
        }
        _ => false,
    }
}

/// The refusal for withdrawing an entry the concrete sequence does not
/// hold: it is live only through a YAML merge key or alias, and
/// honoring the withdrawal would mean rewriting the anchor's owning
/// document, which this edit does not do.
fn inherited_withdrawal_error(removal: &str, what: &str) -> CliError {
    CliError::Config(format!(
        "{what}: cannot withdraw '{removal}' from \
         '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}': the entry is exposed through a \
         YAML merge key or alias, which the installer cannot edit; remove it from \
         the anchor definition by hand"
    ))
}

/// Apply a `skills.customDirectories` edit to a parsed config
/// document, touching only that key: withdraw one occurrence of each
/// entry listed in `removals` (the first still present) and append the
/// entries in `additions` (in order). The installer owns only the
/// occurrences it registered, so a duplicate entry the user added
/// independently survives the withdrawal. Every other byte of the
/// document — comments, key order, unknown keys, unrelated values — is
/// preserved. The document's `skills` / `skills.customDirectories`
/// shape is validated first (fail closed) so a hand-written config the
/// installer cannot safely edit is refused instead of rewritten.
///
/// The model is merge-expanded, so it also sees entries a YAML merge
/// key or alias contributes. When such entries have no concrete
/// sequence to append to, the new concrete `customDirectories` key
/// shadows them; they are materialized into it first so the shadowing
/// loses nothing. A `skills` mapping that itself is live only through
/// a root-level merge key or alias cannot be preserved that way —
/// shadowing it would drop sibling keys the concrete document does not
/// show — so that edit is refused. Returns the new serialization.
pub fn edit_config_custom_dirs(
    doc: &Document,
    model: &Value,
    removals: &[String],
    additions: &[String],
    what: &str,
) -> Result<String, CliError> {
    let model_entries = custom_dir_entries(model, what)?;
    // Shape validation above ruled out a non-mapping `skills` value, so
    // a missing concrete mapping means the key is absent, null, or live
    // only through a merge key or alias.
    let skills_mapping = match doc.get_mapping(SKILLS_KEY) {
        Some(mapping) => mapping,
        None => {
            // A non-empty `skills` mapping in the merge-expanded model
            // with no concrete mapping in the document is exposed
            // through a YAML merge key or alias at the document root.
            // Creating a concrete `skills` key would shadow the merged
            // mapping wholesale — sibling keys the concrete document
            // does not show would be lost — and materializing it from
            // the model would rewrite values the installer does not
            // own, so refuse instead of rewriting.
            if model_has_skills_mapping(model) {
                return Err(CliError::Config(format!(
                    "{what}: cannot register '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' \
                     entries — the '{SKILLS_KEY}' mapping is exposed through a YAML \
                     merge key or alias at the document root, which the installer \
                     cannot edit; move it to a concrete '{SKILLS_KEY}' mapping by hand"
                )));
            }
            let created = Mapping::new_pending_block();
            // `Document::set` creates the root mapping when the
            // document is still empty.
            match doc.as_mapping() {
                Some(mapping) => {
                    mapping.set(SKILLS_KEY, created);
                }
                None => {
                    // False means the document has no root mapping to
                    // extend (e.g. a bare scalar document): refuse
                    // rather than silently dropping the registration.
                    if !doc.set(SKILLS_KEY, created) {
                        return Err(CliError::Config(format!(
                            "{what}: cannot register '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' \
                             entries — the document has no root mapping"
                        )));
                    }
                }
            }
            // The key was just set to a mapping, so the lookup cannot
            // miss; refuse rather than silently dropping the additions
            // if it somehow does.
            let Some(mapping) = doc.get_mapping(SKILLS_KEY) else {
                return Err(CliError::Config(format!(
                    "{what}: cannot register '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' \
                     entries — the created mapping is missing"
                )));
            };
            mapping
        }
    };
    // Shape validation above ruled out a non-sequence
    // `customDirectories` value, so a missing concrete sequence means
    // the key is absent, null, or live only through a merge key or
    // alias.
    let sequence = match skills_mapping.get_sequence(CUSTOM_DIRECTORIES_KEY) {
        Some(sequence) => sequence,
        None => {
            // A withdrawal the concrete document cannot perform must
            // stay refused even though the sequence created below
            // materializes the inherited entries: seeding must never
            // make an entry the installer does not own withdrawable.
            for removal in removals {
                if model_entries.iter().any(|entry| entry == removal) {
                    return Err(inherited_withdrawal_error(removal, what));
                }
            }
            let created = Sequence::new_pending_block();
            skills_mapping.set(CUSTOM_DIRECTORIES_KEY, created);
            // The key was just set to a sequence, so the lookup cannot
            // miss; refuse rather than silently dropping the additions
            // if it somehow does.
            let Some(sequence) = skills_mapping.get_sequence(CUSTOM_DIRECTORIES_KEY) else {
                return Err(CliError::Config(format!(
                    "{what}: cannot register '{SKILLS_KEY}.{CUSTOM_DIRECTORIES_KEY}' \
                     entries — the created sequence is missing"
                )));
            };
            // Entries the model exposes without a concrete sequence are
            // inherited through a YAML merge key or alias. The new
            // concrete key shadows them, so materialize them first —
            // occurrence for occurrence, in model order — and the
            // shadowing loses nothing.
            for entry in &model_entries {
                sequence.push(ScalarValue::string(entry));
            }
            sequence
        }
    };
    // Each `removals` item withdraws exactly one occurrence — the first
    // still present — never a set-wide filter, so a duplicate the user
    // added independently survives. The values are re-collected after
    // each removal so the indexes of the remaining entries stay valid.
    for removal in removals {
        let values: Vec<_> = sequence.values().collect();
        let index = values.iter().position(|node| {
            node.as_scalar()
                .is_some_and(|scalar| ScalarValue::from_scalar(scalar).value() == removal.as_str())
        });
        if let Some(index) = index {
            sequence.remove(index);
            continue;
        }
        // The model is merge-expanded (see `yamlwork::model_of`), so an
        // entry the concrete sequence does not hold can still be live
        // through a YAML merge key or alias. Withdrawing it would mean
        // rewriting the anchor's owning document, which this edit does
        // not do — refuse explicitly instead of silently leaving the
        // entry behind while the caller discharges its ownership.
        if model_entries.iter().any(|entry| entry == removal) {
            return Err(inherited_withdrawal_error(removal, what));
        }
    }
    for addition in additions {
        sequence.push(ScalarValue::string(addition));
    }
    Ok(doc.to_string())
}
