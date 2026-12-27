//! Storing what became of an import: each row's outcome, their counts, and
//! the import's own status.

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, QueryFilter, QuerySelect,
};
use uuid::Uuid;

use crate::db::now;
use crate::entity::enums::{ImportOutcome, ImportStatus};
use crate::entity::{import, import_item};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::apply::Applied;
use crate::import_export::models::ImportReport;

/// Count the rows' outcomes onto the import.
pub(super) async fn tally(
    db: &DatabaseConnection,
    import_id: Uuid,
) -> Result<ImportReport, ImportExportError> {
    let rows: Vec<(ImportOutcome, i64)> = import_item::Entity::find()
        .select_only()
        .column(import_item::Column::Outcome)
        .column_as(import_item::Column::Id.count(), "rows")
        .filter(import_item::Column::ImportId.eq(import_id))
        .group_by(import_item::Column::Outcome)
        .into_tuple()
        .all(db)
        .await?;
    let count = |o: ImportOutcome| {
        rows.iter()
            .filter(|(outcome, _)| *outcome == o)
            .map(|(_, n)| u32::try_from(*n).unwrap_or(u32::MAX))
            .sum::<u32>()
    };
    let mut report = ImportReport {
        total: 0,
        applied: count(ImportOutcome::Applied),
        skipped: count(ImportOutcome::Skipped),
        unmatched: count(ImportOutcome::Unmatched),
        failed: count(ImportOutcome::Failed),
        pending_retry: count(ImportOutcome::PendingRetry) + count(ImportOutcome::Pending),
    };
    report.total =
        report.applied + report.skipped + report.unmatched + report.failed + report.pending_retry;
    import::ActiveModel {
        id: Unchanged(import_id),
        total_count: Set(report.total as i32),
        applied_count: Set(report.applied as i32),
        skipped_count: Set(report.skipped as i32),
        unmatched_count: Set(report.unmatched as i32),
        failed_count: Set(report.failed as i32),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(report)
}

/// Lock an import row for the rest of `txn`, if its outcome is one of
/// `expected`; otherwise `Err` with the outcome it has now.
pub(super) async fn lock_if(
    txn: &DatabaseTransaction,
    item_id: Uuid,
    expected: &[ImportOutcome],
) -> Result<Result<import_item::Model, ImportOutcome>, ImportExportError> {
    let locked = import_item::Entity::find_by_id(item_id)
        .lock_exclusive()
        .one(txn)
        .await?
        .ok_or_else(|| ImportExportError::Internal(format!("import row {item_id} vanished")))?;
    Ok(if expected.contains(&locked.outcome) {
        Ok(locked)
    } else {
        Err(locked.outcome)
    })
}

/// Store a row's outcome.
pub(super) async fn write_outcome(
    txn: &DatabaseTransaction,
    item: &import_item::Model,
    o: Outcome,
) -> Result<import_item::Model, ImportExportError> {
    let mut am = import_item::ActiveModel {
        id: Unchanged(item.id),
        outcome: Set(o.outcome),
        matched_media_id: Set(o.media_id),
        confidence: Set(o.confidence),
        error: Set(o.error),
        ..Default::default()
    };
    // A matched row keeps the candidates it was shown, if it was resolved
    // by hand from them, unless its match brings its own.
    if o.candidates.is_some()
        || !matches!(o.outcome, ImportOutcome::Applied | ImportOutcome::Skipped)
    {
        am.candidates = Set(o.candidates);
    }
    Ok(am.update(txn).await?)
}

/// What one row came to, as it is stored.
#[derive(Debug)]
pub(super) struct Outcome {
    pub outcome: ImportOutcome,
    pub media_id: Option<Uuid>,
    pub confidence: Option<f32>,
    pub candidates: Option<serde_json::Value>,
    pub error: Option<String>,
}

impl Outcome {
    pub fn new(outcome: ImportOutcome) -> Self {
        Self {
            outcome,
            media_id: None,
            confidence: None,
            candidates: None,
            error: None,
        }
    }

    pub fn failed(why: String) -> Self {
        Self {
            error: Some(why),
            ..Self::new(ImportOutcome::Failed)
        }
    }

    pub fn retry(why: String) -> Self {
        Self {
            error: Some(why),
            ..Self::new(ImportOutcome::PendingRetry)
        }
    }

    pub fn applied(applied: Result<Applied, String>, media_id: Uuid, confidence: f32) -> Self {
        let (outcome, error) = match applied {
            Ok(Applied::Applied) => (ImportOutcome::Applied, None),
            Ok(Applied::Skipped) => (ImportOutcome::Skipped, None),
            Err(why) => (ImportOutcome::Failed, Some(why)),
        };
        Self {
            media_id: Some(media_id),
            confidence: Some(confidence),
            error,
            ..Self::new(outcome)
        }
    }
}

/// Move an import on to `status`.
pub(super) async fn set_status<C: ConnectionTrait>(
    db: &C,
    import_id: Uuid,
    status: ImportStatus,
    error: Option<String>,
) -> Result<(), ImportExportError> {
    let mut am = import::ActiveModel {
        id: Unchanged(import_id),
        status: Set(status),
        error: Set(error),
        ..Default::default()
    };
    match status {
        // Kept from the first run: an import that comes back is still
        // the one that began then.
        ImportStatus::Running => {
            import::Entity::update_many()
                .col_expr(import::Column::StartedAt, Expr::current_timestamp())
                .filter(import::Column::Id.eq(import_id))
                .filter(import::Column::StartedAt.is_null())
                .exec(db)
                .await?;
        }
        ImportStatus::Completed | ImportStatus::Failed => am.completed_at = Set(Some(now())),
        ImportStatus::Pending => {}
    }
    am.update(db).await?;
    Ok(())
}
