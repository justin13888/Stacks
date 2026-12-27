//! Adopting an import's plan: whether it can be, and writing it whole.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait,
    QueryFilter, QuerySelect, Statement, TransactionTrait,
};
use uuid::Uuid;

use super::lists::{self, Intent, ListChoices, list_choices};
use super::outcome::{move_on, tally};
use super::stored;
use crate::entity::enums::{ImportOutcome, ImportStatus, MediaKind};
use crate::entity::{import, import_item, media};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::apply::Adoption;
use crate::import_export::import::library::{self, Tracked};
use crate::import_export::import::plan::{self, Choices, Plan, Snapshot};
use crate::import_export::models::UnmappedList;

/// What is left to decide before an import can be adopted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Readiness {
    /// Rows with no title that are not set aside.
    pub undecided: Vec<i32>,
    /// Rows matched to the same title, together: all but one of each has to
    /// be set aside or matched to another.
    pub same_title: Vec<Vec<i32>>,
    /// Lists that are no status of Stacks', with rows waiting to be told what
    /// their titles become.
    pub unplaced: Vec<UnmappedList>,
    /// Unexpected parts of the file nobody has acknowledged.
    pub unacknowledged: i32,
}

impl Readiness {
    pub fn of(import: &import::Model, items: &[import_item::Model]) -> Self {
        let mut undecided = Vec::new();
        let mut titles: BTreeMap<Uuid, Vec<i32>> = BTreeMap::new();
        // Choices that no longer read are none: they are asked for again.
        let choices = list_choices(import).unwrap_or_default();
        let unplaced: BTreeSet<UnmappedList> = items
            .iter()
            .filter(|i| !matches!(i.outcome, ImportOutcome::SetAside | ImportOutcome::Applied))
            .filter_map(lists::list_of)
            .filter(|list| !choices.contains_key(list))
            .collect();
        for item in items {
            match (item.outcome, item.matched_media_id) {
                (ImportOutcome::SetAside | ImportOutcome::Applied, _) => {}
                (ImportOutcome::Matched, Some(title)) => {
                    titles.entry(title).or_default().push(item.row_number);
                }
                _ => undecided.push(item.row_number),
            }
        }
        let mut same_title: Vec<Vec<i32>> =
            titles.into_values().filter(|rows| rows.len() > 1).collect();
        same_title.sort_unstable();
        let seen = i32::try_from(import.acknowledged.len()).unwrap_or(i32::MAX);
        Self {
            undecided,
            same_title,
            unplaced: unplaced.into_iter().collect(),
            unacknowledged: (import.unexpected_count.unwrap_or(0) - seen).max(0),
        }
    }

    pub fn is_ready(&self) -> bool {
        *self == Self::default()
    }

    /// What is left, in words.
    fn left(&self) -> String {
        let mut left = Vec::new();
        if !self.undecided.is_empty() {
            left.push(format!(
                "{} rows need a title or to be set aside",
                self.undecided.len()
            ));
        }
        if !self.same_title.is_empty() {
            left.push(format!(
                "{} titles have more than one row",
                self.same_title.len()
            ));
        }
        if !self.unplaced.is_empty() {
            left.push(format!(
                "{} lists that Stacks has no status for need a choice",
                self.unplaced.len()
            ));
        }
        if self.unacknowledged > 0 {
            left.push(format!(
                "{} unexpected parts of the file are not acknowledged",
                self.unacknowledged
            ));
        }
        left.join("; ")
    }
}

/// Why a plan was not adopted. Nothing was written to the library.
#[derive(Debug, thiserror::Error)]
pub enum AdoptError {
    /// The import has no plan to adopt: it is not read yet, or it failed or
    /// was discarded.
    #[error("the import is {0}, so it has no plan to adopt")]
    NoPlan(ImportStatus),
    #[error("{}", .0.left())]
    NotReady(Readiness),
    /// The library changed since these rows were planned. Their plans were
    /// worked out again, for the user to look at.
    #[error("your library changed on {} titles since they were planned", .0.len())]
    Outdated(Vec<i32>),
    #[error(transparent)]
    Other(#[from] ImportExportError),
}

impl From<sea_orm::DbErr> for AdoptError {
    fn from(e: sea_orm::DbErr) -> Self {
        Self::Other(e.into())
    }
}

/// What adopting `item`, matched to a title of `kind`, does, or did; `None`
/// for a row with no plan, as one on a list `lists` says nothing about.
pub fn plan_of(
    item: &import_item::Model,
    kind: MediaKind,
    lists: &ListChoices,
) -> Option<(Snapshot, Plan)> {
    if !matches!(
        item.outcome,
        ImportOutcome::Matched | ImportOutcome::Applied
    ) {
        return None;
    }
    let snapshot: Snapshot = serde_json::from_value(item.snapshot.clone()?).ok()?;
    let choices: Choices = serde_json::from_value(item.choices.clone()).ok()?;
    let held = snapshot.held.as_ref();
    let plan = match lists::intent(item, lists)? {
        Intent::Track(entry) => plan::plan(held, &entry, kind, &choices),
        Intent::Block(entry) => plan::block(held, snapshot.blocked, &entry, kind, &choices),
    };
    Some((snapshot, plan))
}

/// How often adoption starts over when a title joins the library under it.
const TRIES: usize = 3;

/// Apply the plan of an import to its owner's library, all of it in one
/// transaction, or nothing.
///
/// The library is compared with the one each row was planned against, with
/// the entries locked. Where they differ nothing is applied: those rows are
/// planned again and named by [`AdoptError::Outdated`]. Otherwise what is
/// written is exactly what the plan says. Adopting an adopted import changes
/// nothing.
pub async fn adopt(db: &DatabaseConnection, import_id: Uuid) -> Result<(), AdoptError> {
    for _ in 1..TRIES {
        match try_adopt(db, import_id).await {
            // A title new to the library when it was read joined it before
            // it was written, so there was no entry to lock. Read it again.
            Err(AdoptError::Other(ImportExportError::Db(e)))
                if crate::db::is_unique_violation(&e) => {}
            done => return done,
        }
    }
    try_adopt(db, import_id).await
}

async fn try_adopt(db: &DatabaseConnection, import_id: Uuid) -> Result<(), AdoptError> {
    let txn = db.begin().await?;
    let import = stored::lock(&txn, import_id).await?;
    match import.status {
        ImportStatus::Adopted => return Ok(()),
        ImportStatus::Planned => {}
        status => return Err(AdoptError::NoPlan(status)),
    }
    let items = stored::items(&txn, import_id).await?;
    let readiness = Readiness::of(&import, &items);
    if !readiness.is_ready() {
        return Err(AdoptError::NotReady(readiness));
    }

    let matched = matched(&items);
    let titles: Vec<Uuid> = matched.iter().map(|(title, _)| *title).collect();
    let library = library::read(&txn, import.user_id, &titles, true).await?;
    let blocked = library::blocked(&txn, import.user_id, &titles).await?;
    let lists = list_choices(&import)?;
    let kinds = kinds(&txn, &titles).await?;
    let mut plans = Vec::with_capacity(matched.len());
    let mut outdated = Vec::new();
    for (title, item) in matched {
        let kind = kinds
            .get(&title)
            .copied()
            .ok_or_else(|| ImportExportError::Internal(format!("title {title} vanished")))?;
        match plan_of(item, kind, &lists) {
            // The blocklist only matters to a row that is to go on it.
            Some((snapshot, plan))
                if snapshot.held.as_ref() == library.get(&title).map(|t| &t.held)
                    && (!lists::blocks(item, &lists)
                        || snapshot.blocked == blocked.contains(&title)) =>
            {
                plans.push((title, plan));
            }
            _ => outdated.push((title, item)),
        }
    }
    if !outdated.is_empty() {
        write_snapshots(&txn, &outdated, &library, &blocked, true).await?;
        txn.commit().await?;
        let rows = outdated.iter().map(|(_, item)| item.row_number).collect();
        return Err(AdoptError::Outdated(rows));
    }

    Adoption {
        txn: &txn,
        user_id: import.user_id,
        import_id,
    }
    .write(&plans, &library)
    .await?;
    import_item::Entity::update_many()
        .col_expr(
            import_item::Column::Outcome,
            Expr::value(ImportOutcome::Applied.as_str()),
        )
        .filter(import_item::Column::ImportId.eq(import_id))
        .filter(import_item::Column::Outcome.eq(ImportOutcome::Matched))
        .exec(&txn)
        .await?;
    tally(&txn, import_id).await?;
    move_on(&txn, import_id, ImportStatus::Adopted, None).await?;
    txn.commit().await?;
    Ok(())
}

/// The rows with a title to adopt, each with it.
fn matched(items: &[import_item::Model]) -> Vec<(Uuid, &import_item::Model)> {
    items
        .iter()
        .filter(|i| i.outcome == ImportOutcome::Matched)
        .filter_map(|i| Some((i.matched_media_id?, i)))
        .collect()
}

async fn kinds(
    txn: &DatabaseTransaction,
    titles: &[Uuid],
) -> Result<HashMap<Uuid, MediaKind>, sea_orm::DbErr> {
    let kinds: Vec<(Uuid, MediaKind)> = media::Entity::find()
        .select_only()
        .columns([media::Column::Id, media::Column::Kind])
        .filter(media::Column::Id.is_in(titles.to_vec()))
        .into_tuple()
        .all(txn)
        .await?;
    Ok(kinds.into_iter().collect())
}

/// Plan every matched row of `import` against the library as it is now.
pub(super) async fn take_snapshots(
    txn: &DatabaseTransaction,
    import: &import::Model,
) -> Result<(), ImportExportError> {
    let items = stored::items(txn, import.id).await?;
    snapshot_rows(txn, import.user_id, &items).await
}

/// Plan the matched rows among `items` against the library as it is now.
pub(super) async fn snapshot_rows(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    items: &[import_item::Model],
) -> Result<(), ImportExportError> {
    let matched = matched(items);
    let titles: Vec<Uuid> = matched.iter().map(|(title, _)| *title).collect();
    let library = library::read(txn, user_id, &titles, false).await?;
    let blocked = library::blocked(txn, user_id, &titles).await?;
    write_snapshots(txn, &matched, &library, &blocked, false).await
}

async fn write_snapshots(
    txn: &DatabaseTransaction,
    rows: &[(Uuid, &import_item::Model)],
    library: &HashMap<Uuid, Tracked>,
    blocked: &HashSet<Uuid>,
    refreshed: bool,
) -> Result<(), ImportExportError> {
    let taken_at = chrono::Utc::now();
    let mut ids = Vec::with_capacity(rows.len());
    let mut snapshots = Vec::with_capacity(rows.len());
    for (title, item) in rows {
        let snapshot = Snapshot {
            taken_at,
            refreshed,
            held: library.get(title).map(|t| t.held.clone()),
            blocked: blocked.contains(title),
        };
        ids.push(item.id);
        snapshots.push(
            serde_json::to_string(&snapshot)
                .map_err(|e| ImportExportError::Serialization(e.to_string()))?,
        );
    }
    txn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE import_items i SET snapshot = s.held::jsonb \
         FROM unnest($1::uuid[], $2::text[]) AS s (id, held) WHERE i.id = s.id",
        [ids.into(), snapshots.into()],
    ))
    .await?;
    Ok(())
}
