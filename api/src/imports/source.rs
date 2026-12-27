//! The files an import reads.

use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::ImportSource as CoreSource;

/// Where an upload came from, which says how it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    /// MyAnimeList's own XML export (decompressed).
    MalXml,
    /// MyAnimeList API v2's anime list (one page, or an array of pages).
    MalJson,
    /// TMDB account lists: the rated, watchlist and favourite endpoints'
    /// responses, keyed by endpoint or on their own.
    TmdbJson,
}

impl From<ImportSource> for CoreSource {
    fn from(s: ImportSource) -> Self {
        match s {
            ImportSource::MalXml => Self::MalXml,
            ImportSource::MalJson => Self::MalJson,
            ImportSource::TmdbJson => Self::TmdbJson,
        }
    }
}

impl From<CoreSource> for ImportSource {
    fn from(s: CoreSource) -> Self {
        match s {
            CoreSource::MalXml => Self::MalXml,
            CoreSource::MalJson => Self::MalJson,
            CoreSource::TmdbJson => Self::TmdbJson,
        }
    }
}
