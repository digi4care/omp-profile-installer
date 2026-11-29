//! Per-command config handling modes.
//!
//! Config modes are selected per command and are never remembered: the
//! installer derives update and remove behavior from what the manifest
//! recorded, not from flags a previous command happened to pass.

use std::fmt;
use std::str::FromStr;

/// Which side of a merge conflict wins when the OMP target profile
/// already has a value for a key the profile package also ships.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergePrecedence {
    /// The existing target-profile value wins (default).
    TargetProfile,
    /// The profile-package value wins.
    Profile,
}

impl MergePrecedence {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergePrecedence::TargetProfile => "target-profile",
            MergePrecedence::Profile => "profile",
        }
    }
}

impl fmt::Display for MergePrecedence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MergePrecedence {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "target-profile" => Ok(MergePrecedence::TargetProfile),
            "profile" => Ok(MergePrecedence::Profile),
            other => Err(format!(
                "invalid config precedence '{other}'; expected 'target-profile' or 'profile'"
            )),
        }
    }
}

/// How a command handles the profile package's `config.yml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigMode {
    /// Safe default: never rewrite an existing active `config.yml`;
    /// publish the package config as a `config.yml.new` candidate.
    Candidate,
    /// Structural merge of the package config into the active config.
    Merge {
        /// Which side wins when both define a value.
        precedence: MergePrecedence,
    },
    /// Full replacement of the active config (backup + restore on remove).
    Replace,
}
