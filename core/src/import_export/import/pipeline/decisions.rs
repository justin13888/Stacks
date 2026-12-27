//! What an import's owner decides about its plan before adopting it. None of
//! it touches the library.

use std::collections::BTreeSet;

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::sea_query::Expr;
use sea_orm::sea_query::extension::postgres::PgExpr;
use sea_orm::{
    ActiveModelTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, QueryFilter,
    TransactionTrait,
};
use uuid::Uuid;

use super::ImportPipeline;
use super::adoption::snapshot_rows;
use super::lists;
use super::outcome::{Outcome, move_on, tally, write_outcome};
use super::stored::{self, find_item, row_of};
use crate::entity::enums::{ImportOutcome, ImportStatus, MatchMethod};
use crate::entity::{import, import_item};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::plan::{Choices, PlanField, Side};
use crate::import_export::import::report::FindingGroup;
use crate::import_export::models::{ListChoice, UnmappedList};
use crate::media::{MediaError, MediaId, MediaService};

/// Why a decision was not taken. Nothing changed.
#[derive(Debug, thiserror::Error)]
pub enum DecideError {
    /// The import is adopted or discarded: its plan is settled.
    #[error("the import is {0}, so nothing in it can change")]
    Settled(ImportStatus),
    /// The import has no row with that number.
    #[error("the import has no row {0}")]
    NoSuchRow(i32),
    /// The import has no unexpected part at that place.
    #[error("the import has no unexpected part numbered {0}")]
    NoSuchFinding(i32),
    /// The row cannot take the decision as it stands.
    #[error("row {row} is {outcome}; {allowed}")]
    NotAllowed {
        row: i32,
        outcome: ImportOutcome,
        /// Which rows take it.
        allowed: &'static str,
    },
    /// The row says something Stacks could only guess at, so it can be
    /// adopted for no title ([`crate::import_export::ImportEntry::refusal`]).
    #[error("the row cannot be imported: {0}")]
    Unusable(String),
    /// What the lists' titles become is decided once every row is read.
    #[error("the import is {0}; its lists can be decided about once it is planned")]
    NotPlanned(ImportStatus),
    /// The title named does not exist.
    #[error("{0}")]
    TitleNotFound(String),
    #[error(transparent)]
    Other(#[from] ImportExportError),
}

impl From<sea_orm::DbErr> for DecideError {
    fn from(e: sea_orm::DbErr) -> Self {
        Self::Other(e.into())
    }
}

/// A decision about some rows of an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Leave the rows out. Without rows named, every one that has no title.
    SetAside,
    /// Take back [`SetAside`](Self::SetAside).
    Include,
    /// Give the fields this side's value; no fields named are all but the
    /// trash ([`PlanField::VALUES`]).
    Use { side: Side, fields: Vec<PlanField> },
    /// Go back to the rule for these fields; none named are all of them.
    Reset { fields: Vec<PlanField> },
    /// What the titles of a list that is no status of Stacks' become. It is
    /// about the whole list, whatever rows are named.
    PlaceList {
        list: UnmappedList,
        choice: ListChoice,
    },
    /// Take rows the file calls completed with no episode watched as watched
    /// whole, or take that back.
    MarkWatched { watched: bool },
    /// Take rows that look to be about a later season of their title as about
    /// its first one, or take that back.
    FirstSeason { first: bool },
}

impl Decision {
    /// The outcomes of the rows it can be taken about, and that in words.
    fn takes(&self) -> (&'static [ImportOutcome], &'static str) {
        use ImportOutcome::{Failed, Matched, SetAside, Unmatched};
        match self {
            Self::SetAside => (
                &[Matched, Unmatched, Failed, SetAside],
                "only a row that has been read can be set aside",
            ),
            Self::Include => (
                &[SetAside, Matched],
                "only a row that was set aside can be included again",
            ),
            Self::Use { .. } | Self::Reset { .. } => {
                (&[Matched], "only a row with a title has values to choose")
            }
            Self::PlaceList { .. } => (&[], "a list is decided about whole"),
            Self::MarkWatched { .. } => (
                &[Matched],
                "only a completed row that counts no episode watched can be marked",
            ),
            Self::FirstSeason { .. } => (
                &[Matched],
                "only a row that looks like a later season can be taken as the first",
            ),
        }
    }

    /// Whether `item` is a row it can be taken about.
    fn fits(&self, item: &import_item::Model) -> bool {
        self.takes().0.contains(&item.outcome)
            && match self {
                Self::MarkWatched { .. } => lists::can_mark(item),
                Self::FirstSeason { .. } => lists::can_place_season(item),
                _ => true,
            }
    }
}

/// The import, locked, if its plan is still open.
async fn lock_open(
    txn: &DatabaseTransaction,
    import_id: Uuid,
) -> Result<import::Model, DecideError> {
    let import = stored::lock(txn, import_id).await?;
    match import.status {
        s @ (ImportStatus::Adopted | ImportStatus::Discarded) => Err(DecideError::Settled(s)),
        _ => Ok(import),
    }
}

/// Take `decision` about the rows numbered `rows`, or about every row it can
/// be taken about when `rows` is `None`. All of them, or none.
pub async fn decide(
    db: &DatabaseConnection,
    import_id: Uuid,
    rows: Option<&[i32]>,
    decision: &Decision,
) -> Result<(), DecideError> {
    let txn = db.begin().await?;
    let import = lock_open(&txn, import_id).await?;
    let items = stored::items(&txn, import_id).await?;
    if let Decision::PlaceList { list, choice } = decision {
        lists::place(&txn, &import, &items, *list, *choice).await?;
        tally(&txn, import_id).await?;
        txn.commit().await?;
        return Ok(());
    }
    let (_, allowed) = decision.takes();
    let about: Vec<&import_item::Model> = match rows {
        Some(rows) => rows
            .iter()
            .map(|&row| {
                let item = items
                    .iter()
                    .find(|i| i.row_number == row)
                    .ok_or(DecideError::NoSuchRow(row))?;
                if decision.fits(item) {
                    Ok(item)
                } else {
                    Err(DecideError::NotAllowed {
                        row,
                        outcome: item.outcome,
                        allowed,
                    })
                }
            })
            .collect::<Result<_, _>>()?,
        None => items
            .iter()
            .filter(|i| match decision {
                Decision::SetAside => {
                    matches!(i.outcome, ImportOutcome::Unmatched | ImportOutcome::Failed)
                }
                _ => decision.fits(i),
            })
            .collect(),
    };
    match decision {
        Decision::SetAside => {
            move_rows(&txn, about.iter().copied(), ImportOutcome::SetAside).await?;
        }
        Decision::Include => {
            include(&txn, &import, &about).await?;
            lists::reopen(&txn, &import, about.iter().copied()).await?;
        }
        Decision::Use { side, fields } => {
            let fields: &[PlanField] = if fields.is_empty() {
                &PlanField::VALUES
            } else {
                fields
            };
            for item in about {
                let mut choices = choices_of(item)?;
                choices.extend(fields.iter().map(|f| (*f, *side)));
                write_choices(&txn, item, &choices).await?;
            }
        }
        Decision::Reset { fields } => {
            for item in about {
                let mut choices = choices_of(item)?;
                choices.retain(|f, _| !fields.is_empty() && !fields.contains(f));
                write_choices(&txn, item, &choices).await?;
            }
        }
        Decision::MarkWatched { watched } => {
            lists::mark(&txn, &about, *watched, rows.is_some()).await?;
        }
        Decision::FirstSeason { first } => {
            lists::place_season(&txn, &about, *first).await?;
        }
        // Taken above.
        Decision::PlaceList { .. } => {}
    }
    tally(&txn, import_id).await?;
    txn.commit().await?;
    Ok(())
}

/// Take rows that were set aside back in.
pub(super) async fn include(
    txn: &DatabaseTransaction,
    import: &import::Model,
    about: &[&import_item::Model],
) -> Result<(), DecideError> {
    // A row goes back to what it was: its title, or why it had none, stayed
    // with it.
    let was = |i: &import_item::Model| match (i.matched_media_id, &i.error) {
        (Some(_), _) => ImportOutcome::Matched,
        (None, Some(_)) => ImportOutcome::Failed,
        (None, None) => ImportOutcome::Unmatched,
    };
    for outcome in [
        ImportOutcome::Matched,
        ImportOutcome::Failed,
        ImportOutcome::Unmatched,
    ] {
        let rows = about.iter().copied().filter(|i| was(i) == outcome);
        move_rows(txn, rows, outcome).await?;
    }
    // Planned against the library as it is now: it may have changed since, or
    // the row may never have been planned.
    let back: BTreeSet<Uuid> = about
        .iter()
        .filter(|i| i.outcome == ImportOutcome::SetAside)
        .map(|i| i.id)
        .collect();
    let mut items = stored::items(txn, import.id).await?;
    items.retain(|i| back.contains(&i.id));
    snapshot_rows(txn, import.user_id, &items).await?;
    Ok(())
}

pub(super) async fn move_rows(
    txn: &DatabaseTransaction,
    rows: impl Iterator<Item = &import_item::Model>,
    outcome: ImportOutcome,
) -> Result<(), DecideError> {
    let ids: Vec<Uuid> = rows.map(|i| i.id).collect();
    if ids.is_empty() {
        return Ok(());
    }
    import_item::Entity::update_many()
        .col_expr(import_item::Column::Outcome, Expr::value(outcome.as_str()))
        // One array, however many rows: a statement has a limit on parameters.
        .filter(Expr::col(import_item::Column::Id).eq_any(ids))
        .exec(txn)
        .await?;
    Ok(())
}

fn choices_of(item: &import_item::Model) -> Result<Choices, ImportExportError> {
    serde_json::from_value(item.choices.clone())
        .map_err(|e| ImportExportError::Serialization(e.to_string()))
}

async fn write_choices(
    txn: &DatabaseTransaction,
    item: &import_item::Model,
    choices: &Choices,
) -> Result<(), ImportExportError> {
    let choices = serde_json::to_value(choices)
        .map_err(|e| ImportExportError::Serialization(e.to_string()))?;
    if choices != item.choices {
        import_item::ActiveModel {
            id: Unchanged(item.id),
            choices: Set(choices),
            ..Default::default()
        }
        .update(txn)
        .await?;
    }
    Ok(())
}

/// Acknowledge unexpected parts of an import's file, by their places in
/// [`super::findings`] (from 0); every one of them when `places` is `None`.
pub async fn acknowledge(
    db: &DatabaseConnection,
    import_id: Uuid,
    places: Option<&[i32]>,
) -> Result<(), DecideError> {
    let findings = super::findings(db, import_id).await?.unwrap_or_default();
    let unexpected: BTreeSet<i32> = (0..)
        .zip(&findings)
        .filter(|(_, f)| f.group == FindingGroup::Unexpected)
        .map(|(place, _)| place)
        .collect();
    let txn = db.begin().await?;
    let import = lock_open(&txn, import_id).await?;
    let mut seen: BTreeSet<i32> = import.acknowledged.into_iter().collect();
    match places {
        None => seen = unexpected,
        Some(places) => {
            if let Some(unknown) = places.iter().find(|p| !unexpected.contains(p)) {
                return Err(DecideError::NoSuchFinding(*unknown));
            }
            seen.extend(places);
        }
    }
    import::ActiveModel {
        id: Unchanged(import_id),
        acknowledged: Set(seen.into_iter().collect()),
        ..Default::default()
    }
    .update_without_returning(&txn)
    .await?;
    txn.commit().await?;
    Ok(())
}

/// Turn an import's plan down. The import and its rows stay on record, and
/// the library is as it was. Discarding it again changes nothing.
pub async fn discard(db: &DatabaseConnection, import_id: Uuid) -> Result<(), DecideError> {
    let txn = db.begin().await?;
    match lock_open(&txn, import_id).await {
        Err(DecideError::Settled(ImportStatus::Discarded)) => return Ok(()),
        found => found?,
    };
    move_on(&txn, import_id, ImportStatus::Discarded, None).await?;
    txn.commit().await?;
    Ok(())
}

impl ImportPipeline {
    /// Match one row to `title` by hand. The match stays with this user's
    /// import rows, so their next import of the same title matches on its
    /// own; it is never written to the shared `media_refs`, where it would
    /// match every other account's rows too.
    ///
    /// Any row the import has read takes a title: one that had none, one set
    /// aside, or one matched to another title, whose choices are dropped with
    /// it.
    pub async fn match_by_hand(
        &self,
        import_id: Uuid,
        row: i32,
        title: &MediaId,
    ) -> Result<(), DecideError> {
        let item = find_item(&self.db, import_id, row)
            .await?
            .ok_or(DecideError::NoSuchRow(row))?;
        let entry = row_of(&item).map_err(ImportExportError::Internal)?;
        if let Some(why) = entry.refusal() {
            return Err(DecideError::Unusable(why));
        }
        let media = match MediaService::new(self.db.clone(), self.metadata.clone())
            .ensure_in_catalog(title)
            .await
        {
            Ok(m) => m,
            Err(MediaError::NotFound(why)) => return Err(DecideError::TitleNotFound(why)),
            Err(e) => return Err(ImportExportError::Internal(e.to_string()).into()),
        };
        let txn = self.db.begin().await?;
        let import = lock_open(&txn, import_id).await?;
        // Locked, so the import job working on the same row finds it settled.
        let item = match super::lock_if(&txn, item.id, MATCHABLE).await? {
            Ok(item) => item,
            Err(outcome) => {
                return Err(DecideError::NotAllowed {
                    row,
                    outcome,
                    allowed: "only a row that has been read can be matched",
                });
            }
        };
        let same = item.matched_media_id == Some(media.id);
        let matched = Outcome {
            // The row keeps the candidates it was shown.
            candidates: item.candidates.clone(),
            ..Outcome::matched(&entry, &media, 1.0, MatchMethod::Hand)
        };
        lists::reopen(&txn, &import, std::iter::once(&item)).await?;
        let item = write_outcome(&txn, &item, matched).await?;
        if !same {
            write_choices(&txn, &item, &Choices::new()).await?;
            lists::mark(&txn, &[&item], false, false).await?;
            lists::place_season(&txn, &[&item], false).await?;
        }
        snapshot_rows(&txn, import.user_id, &[item]).await?;
        tally(&txn, import_id).await?;
        txn.commit().await?;
        Ok(())
    }
}

/// Rows that can be matched by hand: every one the import has read.
const MATCHABLE: &[ImportOutcome] = &[
    ImportOutcome::Matched,
    ImportOutcome::Unmatched,
    ImportOutcome::SetAside,
    ImportOutcome::Failed,
    ImportOutcome::PendingRetry,
];
