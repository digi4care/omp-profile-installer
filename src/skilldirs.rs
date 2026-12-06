//! External skills-root registration in the active config's
//! `skills.customDirectories` list (`install --extra-skills-dir`).
//!
//! Mirrors the extension-registration machinery in `extensions.rs`,
//! one mapping level deeper: the key lives under the `skills` mapping
//! instead of at the document root. The installer owns only the
//! entries it appended (recorded per install in the ownership
//! manifest's `config_skill_dirs`); package-declared and user entries
//! are preserved by every config mode.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use yaml_edit::{
    AnchorRegistry, AsYaml, Document, Mapping, ScalarType, ScalarValue, Sequence, SyntaxKind,
    YamlNode,
};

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

/// The semantic string a concrete sequence entry resolves to, matching
/// the merge-expanded model entry for the same node: a plain or quoted
/// scalar by its value, a tagged scalar by its inner value (the model
/// drops tags), an alias by its anchored target, and a tagged alias
/// (`!owned *root`) by the anchored target's scalar. Anything else
/// yields `None`: it is not a directory path, so it can neither match
/// a withdrawal nor stand in for an addition.
fn entry_string(node: &YamlNode, registry: &AnchorRegistry) -> Option<String> {
    let resolved;
    let node = match node {
        YamlNode::Alias(alias) => {
            resolved = registry.resolve_alias(alias).ok()?;
            &resolved
        }
        other => other,
    };
    let scalar = match node {
        YamlNode::Scalar(scalar) => scalar.clone(),
        YamlNode::TaggedNode(tagged) => match tagged.value() {
            Some(scalar) => scalar,
            // A tag on an alias (`!owned *root`) wraps the alias node,
            // not a scalar: resolve the alias and read the anchored
            // target like any other alias entry.
            None => {
                let inner = tagged.as_node()?.children().find_map(|child| {
                    let child = if child.kind() == SyntaxKind::VALUE {
                        child.children().next()?
                    } else {
                        child
                    };
                    YamlNode::from_syntax(child)
                })?;
                let YamlNode::Alias(alias) = inner else {
                    return None;
                };
                match registry.resolve_alias(&alias).ok()? {
                    YamlNode::Scalar(scalar) => scalar,
                    YamlNode::TaggedNode(target) => target.value()?,
                    _ => return None,
                }
            }
        },
        _ => return None,
    };
    let value = ScalarValue::from_scalar(&scalar);
    (value.scalar_type() == ScalarType::String).then(|| value.value().to_string())
}

/// The comparison key for a directory entry or requested root:
/// `~`-expanded and resolved through the longest existing ancestor, so
/// textually different spellings of the same directory
/// (`/tmp/../tmp/skills` vs `/tmp/skills`) compare equal. `None` when
/// the text is not absolute after expansion: a relative hand-written
/// entry would resolve against whatever directory the process runs
/// from, and comparing on that guess could suppress a registration the
/// user never made.
fn normalized_entry(text: &str) -> Option<String> {
    let expanded = fsx::expanduser(Path::new(text));
    if !expanded.is_absolute() {
        return None;
    }
    fsx::resolve_loose(&expanded).to_str().map(str::to_string)
}

/// `true` when `entries` already holds `dir` — under the same text or
/// under an equivalent spelling of the same directory. Mirrors the
/// addition suppression in `edit_config_custom_dirs`, so a caller that
/// pre-filters its additions with this test never records ownership of
/// an entry the edit leaves unappended.
pub fn entry_held(entries: &[String], dir: &str) -> bool {
    let requested = normalized_entry(dir);
    entries.iter().any(|text| {
        text == dir
            || (requested.is_some() && requested.as_ref() == normalized_entry(text).as_ref())
    })
}

/// The owner registered for `dir` in `owned`, matched by exact text or
/// by an equivalent spelling of the same directory: ownership is
/// recorded under the normalized spelling, but a package config may
/// spell the same directory differently, and an equivalent spelling
/// must not bypass the ownership check.
pub fn equivalent_owner<'a>(owned: &'a BTreeMap<String, String>, dir: &str) -> Option<&'a String> {
    if let Some(owner) = owned.get(dir) {
        return Some(owner);
    }
    let requested = normalized_entry(dir)?;
    owned
        .iter()
        .find(|(held, _)| normalized_entry(held).as_deref() == Some(requested.as_str()))
        .map(|(_, owner)| owner)
}

/// Apply a `skills.customDirectories` edit to a parsed config
/// document, touching only that key: withdraw one occurrence of each
/// entry listed in `removals` (the first still present) and append the
/// entries in `additions` (in order). Matching is semantic, not
/// textual: a concrete entry spelled as a tagged scalar or an alias
/// withdraws like a plain scalar, and an addition whose directory is
/// already held under an equivalent spelling is not appended again —
/// the existing entry keeps its bytes. The installer owns only the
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
        // Entries match by their semantic string, so a concrete entry
        // the model already accepts — a tagged scalar (`- !tag /path`)
        // or an alias to a string (`- *root`) — withdraws like any
        // plain scalar instead of falling through to the
        // inherited-entry refusal below. The registry is rebuilt per
        // removal so a withdrawal that removes an anchor's target
        // cannot leave a later match resolving against stale anchors.
        let registry = AnchorRegistry::from_document(doc);
        let index = values
            .iter()
            .position(|node| entry_string(node, &registry).as_deref() == Some(removal.as_str()));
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
    // An addition the sequence already holds — under the same text or
    // under an equivalent spelling of the same directory — is already
    // registered: appending it would duplicate the root, and rewriting
    // the existing entry to the requested spelling would touch bytes
    // the installer does not own. Callers pre-filter their additions
    // with `entry_held` and never record ownership of an entry this
    // edit leaves unappended, so no suppressed addition is left
    // claiming a live registration it does not have.
    let registry = AnchorRegistry::from_document(doc);
    let existing: Vec<(String, Option<String>)> = sequence
        .values()
        .filter_map(|node| entry_string(&node, &registry))
        .map(|text| {
            let normalized = normalized_entry(&text);
            (text, normalized)
        })
        .collect();
    for addition in additions {
        let requested = normalized_entry(addition);
        let held = existing.iter().any(|(text, normalized)| {
            text == addition || (requested.is_some() && requested == *normalized)
        });
        if !held {
            sequence.push(ScalarValue::string(addition));
        }
    }
    Ok(doc.to_string())
}
