//! Deciding about an import's plan, then adopting or discarding it.

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::import_export::import::ImportPipeline;
use stacks_core::import_export::import::pipeline::{self, AdoptError, DecideError, Decision};
use stacks_core::media::MetadataProvider;

use super::findings::ImportFindingsPath;
use super::lists::{ImportList, ImportListChoice};
use super::plan::{ImportField, ImportSide};
use super::{ImportDetail, ImportError, ImportItemPath, ImportNotFound, ImportPath, own_import};
use crate::ids::TitleRef;
use crate::problem::{Internal, TitleNotFound};
use crate::security::{Caller, Writer};

/// The import is adopted or discarded, so nothing in it can change.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("{0}")]
#[problem(base = crate::problem::BASE, status = 409, title = "Import closed")]
pub struct ImportClosed(String);

/// The import has no row with that number.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("{0}")]
#[problem(base = crate::problem::BASE, status = 404, title = "Import item not found")]
pub struct ImportItemNotFound(String);

/// A row cannot take that decision as it stands.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("{0}")]
#[problem(base = crate::problem::BASE, status = 409, title = "Import item not resolvable")]
pub struct ImportItemNotResolvable(String);

/// What matching a row by hand can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum MatchImportItemError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    ItemNotFound(#[from] ImportItemNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    TitleNotFound(#[from] TitleNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    NotResolvable(#[from] ImportItemNotResolvable),
    #[error(transparent)]
    #[problem(transparent)]
    Closed(#[from] ImportClosed),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What deciding about rows can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum DecideImportItemsError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    ItemNotFound(#[from] ImportItemNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    NotResolvable(#[from] ImportItemNotResolvable),
    #[error(transparent)]
    #[problem(transparent)]
    Closed(#[from] ImportClosed),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What acknowledging findings can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum AcknowledgeImportFindingsError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    /// The import has no unexpected part with that number.
    #[error("{0}")]
    #[problem(status = 404, title = "Import finding not found")]
    ImportFindingNotFound(String),
    #[error(transparent)]
    #[problem(transparent)]
    Closed(#[from] ImportClosed),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What adopting an import can fail with. The library is as it was.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum AdoptImportError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    /// The import has no plan (it is not read yet, it failed, or it was
    /// discarded), or something in the plan is still to be decided.
    #[error("{0}")]
    #[problem(status = 409, title = "Import not adoptable")]
    ImportNotAdoptable(String),
    /// The library changed after the plan was made. The rows it changed for
    /// are planned again, with `refreshed` set.
    #[error("{0}")]
    #[problem(status = 409, title = "Import plan outdated")]
    ImportPlanOutdated(String),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What discarding an import can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum DiscardImportError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    Closed(#[from] ImportClosed),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// `own_import`'s failures, as each operation declares them.
macro_rules! from_lookup {
    ($($error:ident),*) => {$(
        impl From<ImportError> for $error {
            fn from(e: ImportError) -> Self {
                match e {
                    ImportError::NotFound(e) => e.into(),
                    ImportError::Internal(e) => e.into(),
                }
            }
        }
    )*};
}
from_lookup!(
    MatchImportItemError,
    DecideImportItemsError,
    AcknowledgeImportFindingsError,
    AdoptImportError,
    DiscardImportError
);

impl From<DecideError> for MatchImportItemError {
    fn from(e: DecideError) -> Self {
        match e {
            DecideError::Settled(_) => ImportClosed(e.to_string()).into(),
            DecideError::NoSuchRow(_) => ImportItemNotFound(e.to_string()).into(),
            DecideError::NotAllowed { .. } | DecideError::Unusable(_) => {
                ImportItemNotResolvable(e.to_string()).into()
            }
            DecideError::TitleNotFound(why) => TitleNotFound(why).into(),
            DecideError::NoSuchFinding(_) | DecideError::NotPlanned(_) | DecideError::Other(_) => {
                Internal::log(e).into()
            }
        }
    }
}

impl From<DecideError> for DecideImportItemsError {
    fn from(e: DecideError) -> Self {
        match e {
            DecideError::Settled(_) => ImportClosed(e.to_string()).into(),
            DecideError::NoSuchRow(_) => ImportItemNotFound(e.to_string()).into(),
            DecideError::NotAllowed { .. } | DecideError::NotPlanned(_) => {
                ImportItemNotResolvable(e.to_string()).into()
            }
            _ => Internal::log(e).into(),
        }
    }
}

/// The title a row is, chosen by hand.
#[derive(Debug, Schema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportItemMatch {
    pub title: TitleRef,
}

/// A decision about rows of an import: those numbered in `rows`, or without
/// `rows` every one it can be about. It is taken for all of them or none.
#[derive(Debug, Schema, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ImportDecision {
    /// Leave the rows out. They stay listed as `set_aside`, with the title
    /// they had. Without `rows`, every row that has no title.
    SetAside {
        #[serde(default)]
        rows: Option<Vec<i32>>,
    },
    /// Take rows that were set aside back in, as they were.
    Include {
        #[serde(default)]
        rows: Option<Vec<i32>>,
    },
    /// Use one side's value for these fields. No `fields` are all of them
    /// but `trash`, which has to be named.
    Use {
        #[serde(default)]
        rows: Option<Vec<i32>>,
        side: ImportSide,
        #[serde(default)]
        fields: Option<Vec<ImportField>>,
    },
    /// Forget what was chosen for these fields, or for all of them: the
    /// library wins a conflict, and the file fills what is empty.
    Reset {
        #[serde(default)]
        rows: Option<Vec<i32>>,
        #[serde(default)]
        fields: Option<Vec<ImportField>>,
    },
    /// Say what the titles of a list that is no status here become, once for
    /// the whole list. Setting it aside sets its rows aside; taking one back
    /// asks about the list again.
    PlaceList {
        list: ImportList,
        choice: ImportListChoice,
    },
    /// Log every episode of rows the file calls completed with none watched
    /// (`episode_note`), or with `watched` false, none again. Without `rows`,
    /// every one of which the number of episodes is known.
    MarkWatched {
        #[serde(default)]
        rows: Option<Vec<i32>>,
        watched: bool,
    },
    /// Say that rows which look to be about a later season of their title
    /// (`episode_note`) are about its first one, so their episodes are
    /// logged, or with `first` false, take that back.
    FirstSeason { rows: Vec<i32>, first: bool },
}

impl ImportDecision {
    /// The rows it names, and what is decided about them.
    fn into_core(self) -> (Option<Vec<i32>>, Decision) {
        let named = |fields: Option<Vec<ImportField>>| {
            let fields = fields.unwrap_or_default();
            fields.into_iter().map(Into::into).collect()
        };
        match self {
            Self::SetAside { rows } => (rows, Decision::SetAside),
            Self::Include { rows } => (rows, Decision::Include),
            Self::Use { rows, side, fields } => (
                rows,
                Decision::Use {
                    side: side.into(),
                    fields: named(fields),
                },
            ),
            Self::Reset { rows, fields } => (
                rows,
                Decision::Reset {
                    fields: named(fields),
                },
            ),
            Self::PlaceList { list, choice } => (
                None,
                Decision::PlaceList {
                    list: list.into(),
                    choice: choice.into(),
                },
            ),
            Self::MarkWatched { rows, watched } => (rows, Decision::MarkWatched { watched }),
            Self::FirstSeason { rows, first } => (Some(rows), Decision::FirstSeason { first }),
        }
    }
}

/// Unexpected parts of a file the caller has seen.
#[derive(Debug, Schema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportAcknowledgement {
    /// The `number`s of the findings; every unexpected one when `null` or
    /// left out.
    #[serde(default)]
    pub numbers: Option<Vec<i32>>,
}

/// Match an import row to a title by hand.
///
/// Any row the import has read can be matched, one that has another title or
/// was set aside included; what was chosen for the other title is dropped.
/// The title is remembered for the caller's next import of the same
/// MyAnimeList or MyDramaList title. The library does not change until the
/// import is adopted.
#[kynos::patch("/imports/{id}/items/{row}", operation_id = "matchImportItem")]
pub(super) async fn match_import_item(
    Auth(caller): Writer,
    Path(path): Path<ImportItemPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Json(chosen): Json<ImportItemMatch>,
) -> Result<Json<ImportDetail>, MatchImportItemError> {
    let user = Caller::from(caller).id();
    own_import(&db, user, path.id).await?;
    ImportPipeline::new(db.clone(), metadata.clone())
        .match_by_hand(path.id, path.row, chosen.title.media_id())
        .await?;
    Ok(Json(
        ImportDetail::read(&db, user, path.id, &*metadata).await?,
    ))
}

/// Decide about many rows of an import at once.
///
/// Rows can be set aside or included again, and each field the file and the
/// library differ on given either one's value. A MyDramaList list also asks
/// what its undecided and not interested titles become. The choices are kept
/// with the import. The library does not change until the import is adopted.
#[kynos::patch("/imports/{id}/items", operation_id = "decideImportItems")]
pub(super) async fn decide_import_items(
    Auth(caller): Writer,
    Path(path): Path<ImportPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Json(decision): Json<ImportDecision>,
) -> Result<Json<ImportDetail>, DecideImportItemsError> {
    let user = Caller::from(caller).id();
    own_import(&db, user, path.id).await?;
    let (rows, decision) = decision.into_core();
    pipeline::decide(&db, path.id, rows.as_deref(), &decision).await?;
    Ok(Json(
        ImportDetail::read(&db, user, path.id, &*metadata).await?,
    ))
}

/// Acknowledge the unexpected parts of an import's file.
///
/// An import with unexpected parts can be adopted once all of them are
/// acknowledged. Parts with no place in Stacks need no acknowledgement.
#[kynos::patch("/imports/{id}/findings", operation_id = "acknowledgeImportFindings")]
pub(super) async fn acknowledge_import_findings(
    Auth(caller): Writer,
    Path(path): Path<ImportFindingsPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Json(seen): Json<ImportAcknowledgement>,
) -> Result<Json<ImportDetail>, AcknowledgeImportFindingsError> {
    let user = Caller::from(caller).id();
    own_import(&db, user, path.id).await?;
    // Numbered from 1 here, as rows are, and from 0 where they are stored.
    let places: Option<Vec<i32>> = seen
        .numbers
        .map(|n| n.into_iter().map(|n| n.saturating_sub(1)).collect());
    pipeline::acknowledge(&db, path.id, places.as_deref())
        .await
        .map_err(|e| match e {
            DecideError::Settled(_) => ImportClosed(e.to_string()).into(),
            DecideError::NoSuchFinding(place) => {
                AcknowledgeImportFindingsError::ImportFindingNotFound(format!(
                    "the import has no unexpected part numbered {}",
                    i64::from(place) + 1
                ))
            }
            e => Internal::log(e).into(),
        })?;
    Ok(Json(
        ImportDetail::read(&db, user, path.id, &*metadata).await?,
    ))
}

/// Adopt an import: apply its plan to the caller's library.
///
/// Every row needs a title or to be set aside, no two rows may have the same
/// title, and every unexpected part of the file has to be acknowledged. The
/// whole plan is applied in one transaction, and the result is what the plan
/// says. When the library changed on a title since it was planned, nothing
/// is applied: those rows are planned again, for the caller to look at.
/// Adopting an adopted import changes nothing.
#[kynos::post("/imports/{id}/adoptions", operation_id = "adoptImport")]
pub(super) async fn adopt_import(
    Auth(caller): Writer,
    Path(path): Path<ImportPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
) -> Result<Json<ImportDetail>, AdoptImportError> {
    let user = Caller::from(caller).id();
    own_import(&db, user, path.id).await?;
    pipeline::adopt(&db, path.id).await.map_err(|e| match e {
        AdoptError::NoPlan(_) | AdoptError::NotReady(_) => {
            AdoptImportError::ImportNotAdoptable(e.to_string())
        }
        AdoptError::Outdated(_) => AdoptImportError::ImportPlanOutdated(e.to_string()),
        AdoptError::Other(e) => Internal::log(e).into(),
    })?;
    Ok(Json(
        ImportDetail::read(&db, user, path.id, &*metadata).await?,
    ))
}

/// Discard an import, leaving the library as it is.
///
/// The import and its rows stay listed, as `discarded`. An adopted import
/// cannot be discarded.
#[kynos::delete("/imports/{id}", operation_id = "discardImport")]
pub(super) async fn discard_import(
    Auth(caller): Writer,
    Path(path): Path<ImportPath>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<NoContent, DiscardImportError> {
    own_import(&db, Caller::from(caller).id(), path.id).await?;
    pipeline::discard(&db, path.id).await.map_err(|e| match e {
        DecideError::Settled(_) => DiscardImportError::from(ImportClosed(e.to_string())),
        e => Internal::log(e).into(),
    })?;
    Ok(NoContent)
}
