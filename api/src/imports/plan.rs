//! What adopting an import does, as the caller sees it before deciding.

use kynos::prelude::*;
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::{MatchMethod as CoreMethod, MediaKind};
use stacks_core::entity::import_item;
use stacks_core::import_export::import::pipeline::{self, ListChoices, Readiness};
use stacks_core::import_export::import::plan;

use super::lists::ImportList;
use crate::catalog::Status;
use crate::library::RunDate;

/// How a row's title was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMethod {
    /// The catalog already links the file's id to the title.
    CatalogLink,
    /// The caller's earlier import matched the same id to it.
    EarlierImport,
    /// The file gives the title's TMDB id.
    TmdbId,
    /// AniList links the file's MyAnimeList id to it.
    MalLink,
    /// A search for the title's name.
    Title,
    /// The caller chose it.
    Hand,
}

impl From<CoreMethod> for MatchMethod {
    fn from(m: CoreMethod) -> Self {
        match m {
            CoreMethod::CatalogLink => Self::CatalogLink,
            CoreMethod::EarlierImport => Self::EarlierImport,
            CoreMethod::TmdbId => Self::TmdbId,
            CoreMethod::MalLink => Self::MalLink,
            CoreMethod::Title => Self::Title,
            CoreMethod::Hand => Self::Hand,
        }
    }
}

/// A part of a library entry an import can fill in or change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportField {
    /// Whether an entry in the trash comes back out: `file` restores it.
    Trash,
    Status,
    Score,
    Favourite,
    Notes,
    /// The first watch's start.
    Started,
    /// The first watch's finish.
    Completed,
    /// How many times the title was begun, rewatches included.
    Runs,
    /// The episodes, or the movie, watched in the current run.
    Episodes,
    Tags,
    /// For a title of a list that goes on the blocklist, whether it goes there
    /// though it is in the library: `file` blocks it.
    Blocklist,
}

impl From<plan::PlanField> for ImportField {
    fn from(f: plan::PlanField) -> Self {
        match f {
            plan::PlanField::Trash => Self::Trash,
            plan::PlanField::Status => Self::Status,
            plan::PlanField::Score => Self::Score,
            plan::PlanField::Favourite => Self::Favourite,
            plan::PlanField::Notes => Self::Notes,
            plan::PlanField::Started => Self::Started,
            plan::PlanField::Completed => Self::Completed,
            plan::PlanField::Runs => Self::Runs,
            plan::PlanField::Episodes => Self::Episodes,
            plan::PlanField::Tags => Self::Tags,
            plan::PlanField::Blocklist => Self::Blocklist,
        }
    }
}

impl From<ImportField> for plan::PlanField {
    fn from(f: ImportField) -> Self {
        match f {
            ImportField::Trash => Self::Trash,
            ImportField::Status => Self::Status,
            ImportField::Score => Self::Score,
            ImportField::Favourite => Self::Favourite,
            ImportField::Notes => Self::Notes,
            ImportField::Started => Self::Started,
            ImportField::Completed => Self::Completed,
            ImportField::Runs => Self::Runs,
            ImportField::Episodes => Self::Episodes,
            ImportField::Tags => Self::Tags,
            ImportField::Blocklist => Self::Blocklist,
        }
    }
}

/// Whose value a field gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSide {
    Library,
    File,
}

impl From<plan::Side> for ImportSide {
    fn from(s: plan::Side) -> Self {
        match s {
            plan::Side::Library => Self::Library,
            plan::Side::File => Self::File,
        }
    }
}

impl From<ImportSide> for plan::Side {
    fn from(s: ImportSide) -> Self {
        match s {
            ImportSide::Library => Self::Library,
            ImportSide::File => Self::File,
        }
    }
}

/// What a title's entry holds, or what the file says of it. `null` is
/// nothing.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportValues {
    pub status: Option<Status>,
    /// 0–100.
    pub score: Option<i32>,
    pub favourite: Option<bool>,
    pub notes: Option<String>,
    pub started: Option<RunDate>,
    pub completed: Option<RunDate>,
    pub runs: Option<i32>,
    /// Episodes watched in the current run; 1 for a watched movie.
    pub episodes: Option<i32>,
    pub tags: Vec<String>,
}

impl From<plan::Values> for ImportValues {
    fn from(v: plan::Values) -> Self {
        Self {
            status: v.status.map(Status::from),
            score: v.score.map(i32::from),
            favourite: v.favourite,
            notes: v.notes,
            started: v.started.map(RunDate::from),
            completed: v.completed.map(RunDate::from),
            runs: v.runs,
            episodes: v.episodes,
            tags: v.tags.into_iter().collect(),
        }
    }
}

/// A field on which the file offers something the library does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct ImportFieldPlan {
    pub field: ImportField,
    /// Whose value is used: as `decideImportItems` last chose, or else the
    /// file's where the library has nothing, and the library's in a
    /// conflict. A date that would leave the run finished before it started
    /// is never used.
    pub using: ImportSide,
    /// The library says otherwise, rather than nothing.
    pub conflict: bool,
}

/// What adopting a row does to the title as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportEffect {
    /// The title joins the library.
    Added,
    /// The title comes out of the trash.
    Restored,
    Changed,
    Unchanged,
    /// The title is in the trash and stays there, untouched.
    LeftInTrash,
    /// The title goes on the blocklist, and the library stays as it is.
    Blocklisted,
}

impl From<plan::Effect> for ImportEffect {
    fn from(e: plan::Effect) -> Self {
        match e {
            plan::Effect::Added => Self::Added,
            plan::Effect::Restored => Self::Restored,
            plan::Effect::Changed => Self::Changed,
            plan::Effect::Unchanged => Self::Unchanged,
            plan::Effect::LeftInTrash => Self::LeftInTrash,
            plan::Effect::Blocklisted => Self::Blocklisted,
        }
    }
}

/// What adopting a row does; for an adopted import, what it did.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportPlan {
    pub effect: ImportEffect,
    /// The library's side when the plan was worked out; `null` when the
    /// title was in neither the library nor the trash.
    pub library: Option<ImportValues>,
    pub file: ImportValues,
    /// What the title holds once the plan is adopted.
    pub result: ImportValues,
    /// The fields there is something to choose on.
    pub fields: Vec<ImportFieldPlan>,
    /// Episodes (or the movie) adopting it logs as watched.
    pub plays: i32,
    /// When the library was read for this plan.
    pub planned_at: jiff::Timestamp,
    /// The library changed after the plan was first made, which stopped an
    /// adoption, so it was worked out again.
    pub refreshed: bool,
}

impl ImportPlan {
    pub(super) fn of(
        item: &import_item::Model,
        kind: MediaKind,
        lists: &ListChoices,
    ) -> Option<Self> {
        let (snapshot, plan) = pipeline::plan_of(item, kind, lists)?;
        Some(Self {
            effect: plan.effect.into(),
            library: plan.library.map(ImportValues::from),
            file: plan.file.into(),
            result: plan.result.into(),
            fields: plan
                .fields
                .iter()
                .map(|f| ImportFieldPlan {
                    field: f.field.into(),
                    using: f.using.into(),
                    conflict: f.conflict,
                })
                .collect(),
            plays: i32::try_from(plan.logs).unwrap_or(i32::MAX),
            planned_at: crate::temporal::timestamp(snapshot.taken_at),
            refreshed: snapshot.refreshed,
        })
    }
}

/// What is left to decide before an import can be adopted.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct ImportReadiness {
    /// Nothing is left: `adoptImport` applies a `planned` import.
    pub ready: bool,
    /// Rows that need a title, or to be set aside.
    pub undecided: Vec<i32>,
    /// Rows matched to the same title, together. All but one of each has to
    /// be set aside or matched to another title.
    pub same_title: Vec<Vec<i32>>,
    /// Lists of the file's that are no status here, with rows waiting for
    /// `decideImportItems` to say what their titles become.
    pub unplaced: Vec<ImportList>,
    /// Unexpected parts of the file not acknowledged yet.
    pub unacknowledged: i32,
}

impl From<Readiness> for ImportReadiness {
    fn from(r: Readiness) -> Self {
        Self {
            ready: r.is_ready(),
            undecided: r.undecided,
            same_title: r.same_title,
            unplaced: r.unplaced.into_iter().map(ImportList::from).collect(),
            unacknowledged: r.unacknowledged,
        }
    }
}
