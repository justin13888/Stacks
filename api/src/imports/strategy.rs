//! How an import treats a title already in the library.

use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::ConflictStrategy as CoreStrategy;

/// What an import does to a title already in the library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictStrategy {
    /// Leave it as it is.
    #[default]
    Skip,
    /// Replace its status, score, notes, favourite flag and first run's
    /// dates with the row's, where the row has them.
    Overwrite,
    /// Fill in only what the library lacks.
    Merge,
}

impl From<ConflictStrategy> for CoreStrategy {
    fn from(s: ConflictStrategy) -> Self {
        match s {
            ConflictStrategy::Skip => Self::Skip,
            ConflictStrategy::Overwrite => Self::Overwrite,
            ConflictStrategy::Merge => Self::Merge,
        }
    }
}

impl From<CoreStrategy> for ConflictStrategy {
    fn from(s: CoreStrategy) -> Self {
        match s {
            CoreStrategy::Skip => Self::Skip,
            CoreStrategy::Overwrite => Self::Overwrite,
            CoreStrategy::Merge => Self::Merge,
        }
    }
}
