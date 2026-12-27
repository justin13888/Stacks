//! What a pasted MyDramaList list asks of its owner: what the titles of its
//! lists that are no status here become, and whether the titles it calls
//! completed with no episode watched were watched.

use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::entity::import_item;
use stacks_core::import_export::import::pipeline::{self, ListChoices};
use stacks_core::import_export::models::{ListChoice, UnmappedList};

/// A list of the file's that is no status here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportList {
    Undecided,
    NotInterested,
}

impl From<UnmappedList> for ImportList {
    fn from(l: UnmappedList) -> Self {
        match l {
            UnmappedList::Undecided => Self::Undecided,
            UnmappedList::NotInterested => Self::NotInterested,
        }
    }
}

impl From<ImportList> for UnmappedList {
    fn from(l: ImportList) -> Self {
        match l {
            ImportList::Undecided => Self::Undecided,
            ImportList::NotInterested => Self::NotInterested,
        }
    }
}

/// What the titles of a list become.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportListChoice {
    /// They join the library as planned.
    Planning,
    /// They go on the blocklist, and the library stays as it is.
    Blocklist,
    /// They are set aside.
    SetAside,
}

impl From<ListChoice> for ImportListChoice {
    fn from(c: ListChoice) -> Self {
        match c {
            ListChoice::Planning => Self::Planning,
            ListChoice::Blocklist => Self::Blocklist,
            ListChoice::SetAside => Self::SetAside,
        }
    }
}

impl From<ImportListChoice> for ListChoice {
    fn from(c: ImportListChoice) -> Self {
        match c {
            ImportListChoice::Planning => Self::Planning,
            ImportListChoice::Blocklist => Self::Blocklist,
            ImportListChoice::SetAside => Self::SetAside,
        }
    }
}

/// A list in the file that is no status here, and what was chosen for it.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct ImportListRows {
    pub list: ImportList,
    /// The rows on it.
    pub rows: Vec<i32>,
    /// `null` until it is chosen.
    pub choice: Option<ImportListChoice>,
}

impl ImportListRows {
    /// Every such list the import's rows are on.
    pub(super) fn of(items: &[import_item::Model], choices: &ListChoices) -> Vec<Self> {
        [UnmappedList::Undecided, UnmappedList::NotInterested]
            .into_iter()
            .filter_map(|list| {
                let rows: Vec<i32> = items
                    .iter()
                    .filter(|i| pipeline::list_of(i) == Some(list))
                    .map(|i| i.row_number)
                    .collect();
                (!rows.is_empty()).then(|| Self {
                    list: list.into(),
                    rows,
                    choice: choices.get(&list).copied().map(Into::into),
                })
            })
            .collect()
    }
}

/// Why a row logs other episodes than its file counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportEpisodeNote {
    /// The file says it is completed and counts no episode watched, so none
    /// is logged. `mark_watched` logs them all.
    NoneWatched,
    /// The same, and the caller said they were watched.
    MarkedWatched,
    /// The row looks to be about a later season of its title, so its episodes
    /// are not logged as the title's first ones. `first_season` logs them.
    LaterSeason,
    /// The same, and the caller said it is about the first season, so its
    /// episodes are logged.
    FirstSeason,
}

impl From<pipeline::EpisodeNote> for ImportEpisodeNote {
    fn from(n: pipeline::EpisodeNote) -> Self {
        match n {
            pipeline::EpisodeNote::NoneWatched => Self::NoneWatched,
            pipeline::EpisodeNote::MarkedWatched => Self::MarkedWatched,
            pipeline::EpisodeNote::LaterSeason => Self::LaterSeason,
            pipeline::EpisodeNote::FirstSeason => Self::FirstSeason,
        }
    }
}
