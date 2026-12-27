//! An import as it is stored: reading imports and their rows back, and
//! recording what a file was read as.

use std::collections::HashMap;

use sea_orm::ActiveValue::{NotSet, Set, Unchanged};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, Iterable, Order, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select,
    TransactionTrait,
};
use uuid::Uuid;

use crate::entity::enums::ImportOutcome;
use crate::entity::{import, import_item, media};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::report::{Finding, FindingGroup, Parsed};
use crate::import_export::models::ImportEntry;

/// The parts of a file Stacks does not keep, as an import stores them.
pub(super) struct Findings {
    pub stored: serde_json::Value,
    pub no_place: i32,
    pub unexpected: i32,
}

impl Findings {
    pub fn of(parsed: &Parsed) -> Result<Self, ImportExportError> {
        let found = parsed.findings();
        // At most `report::MAX_PARTS` of them.
        let count = |group| found.iter().filter(|f| f.group == group).count() as i32;
        Ok(Self {
            no_place: count(FindingGroup::NoPlace),
            unexpected: count(FindingGroup::Unexpected),
            stored: serde_json::to_value(&found)
                .map_err(|e| ImportExportError::Serialization(e.to_string()))?,
        })
    }
}

/// The parts of an import's file Stacks did not keep, in the order they were
/// read; `None`
/// for one read before they were recorded.
pub async fn findings(
    db: &DatabaseConnection,
    import_id: Uuid,
) -> Result<Option<Vec<Finding>>, ImportExportError> {
    let stored: Option<Option<serde_json::Value>> = import::Entity::find_by_id(import_id)
        .select_only()
        .column(import::Column::Findings)
        .into_tuple()
        .one(db)
        .await?;
    stored
        .flatten()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| ImportExportError::Serialization(e.to_string()))
}

/// Whether the import's file has been read into rows.
pub(super) async fn has_items(
    db: &DatabaseConnection,
    import_id: Uuid,
) -> Result<bool, ImportExportError> {
    Ok(import_item::Entity::find()
        .filter(import_item::Column::ImportId.eq(import_id))
        .count(db)
        .await?
        > 0)
}

/// Record a file's rows, and its findings for an import uploaded before they
/// were recorded with the upload.
pub(super) async fn record(
    db: &DatabaseConnection,
    import_id: Uuid,
    parsed: &Parsed,
) -> Result<(), ImportExportError> {
    let findings = Findings::of(parsed)?;
    let txn = db.begin().await?;
    for (i, row) in parsed.rows.iter().enumerate() {
        import_item::Entity::insert(import_item::ActiveModel {
            id: Set(Uuid::now_v7()),
            import_id: Set(import_id),
            row_number: Set(i as i32 + 1),
            raw: Set(serde_json::to_value(&row.entry)
                .map_err(|e| ImportExportError::Serialization(e.to_string()))?),
            original: Set(Some(row.original.clone())),
            outcome: Set(ImportOutcome::Pending),
            matched_media_id: Set(None),
            confidence: Set(None),
            matched_by: Set(None),
            candidates: Set(None),
            error: Set(None),
            choices: Set(serde_json::json!({})),
            snapshot: Set(None),
            later_season: Set(false),
            first_season: Set(false),
            marked_watched: Set(None),
            created_at: NotSet,
            updated_at: NotSet,
        })
        .on_conflict_do_nothing_on([
            import_item::Column::ImportId,
            import_item::Column::RowNumber,
        ])
        .exec(&txn)
        .await?;
    }
    import::ActiveModel {
        id: Unchanged(import_id),
        findings: Set(Some(findings.stored)),
        no_place_count: Set(Some(findings.no_place)),
        unexpected_count: Set(Some(findings.unexpected)),
        ..Default::default()
    }
    .update(&txn)
    .await?;
    txn.commit().await?;
    Ok(())
}

/// Imports without their original file, which only the pipeline reads, or
/// their findings, which [`findings`] does: listing a user's imports must not
/// load every upload they ever made.
fn without_file() -> Select<import::Entity> {
    import::Entity::find()
        .select_only()
        .columns(
            import::Column::iter()
                .filter(|c| !matches!(c, import::Column::OriginalFile | import::Column::Findings)),
        )
        .column_as(Expr::cust("NULL::bytea"), "original_file")
        .column_as(Expr::cust("NULL::jsonb"), "findings")
}

/// An import, locked for the rest of `txn`, without its original file.
/// Whatever decides about an import or its rows takes this lock first, so
/// decisions and adoption wait for each other.
pub(super) async fn lock(
    txn: &DatabaseTransaction,
    import_id: Uuid,
) -> Result<import::Model, ImportExportError> {
    without_file()
        .filter(import::Column::Id.eq(import_id))
        .lock_exclusive()
        .one(txn)
        .await?
        .ok_or_else(|| ImportExportError::Internal(format!("import {import_id} not found")))
}

/// A user's import, if it is theirs, without its original file.
pub async fn find_for_user(
    db: &DatabaseConnection,
    user_id: Uuid,
    import_id: Uuid,
) -> Result<Option<import::Model>, ImportExportError> {
    Ok(without_file()
        .filter(import::Column::Id.eq(import_id))
        .filter(import::Column::UserId.eq(user_id))
        .one(db)
        .await?)
}

/// One page of a user's imports, newest first (ids are UUIDv7, so
/// time-ordered), before `before` when given, without their original files.
/// At most `limit` rows; ask for one more than a page to learn whether
/// another follows.
pub async fn list_for_user(
    db: &DatabaseConnection,
    user_id: Uuid,
    before: Option<Uuid>,
    limit: u64,
) -> Result<Vec<import::Model>, ImportExportError> {
    let mut query = without_file()
        .filter(import::Column::UserId.eq(user_id))
        .order_by(import::Column::Id, Order::Desc);
    if let Some(before) = before {
        query = query.filter(import::Column::Id.lt(before));
    }
    Ok(query.limit(limit).all(db).await?)
}

/// One row of an import, by its row number.
pub async fn find_item<C: ConnectionTrait>(
    db: &C,
    import_id: Uuid,
    row_number: i32,
) -> Result<Option<import_item::Model>, ImportExportError> {
    Ok(import_item::Entity::find()
        .filter(import_item::Column::ImportId.eq(import_id))
        .filter(import_item::Column::RowNumber.eq(row_number))
        .one(db)
        .await?)
}

/// The rows of an import in file order, each with the catalog row it was
/// matched to, if any.
pub async fn items_with_matches(
    db: &DatabaseConnection,
    import_id: Uuid,
) -> Result<Vec<(import_item::Model, Option<media::Model>)>, ImportExportError> {
    let rows = items(db, import_id).await?;
    let ids: Vec<Uuid> = rows.iter().filter_map(|r| r.matched_media_id).collect();
    let matched: HashMap<Uuid, media::Model> = if ids.is_empty() {
        HashMap::new()
    } else {
        media::Entity::find()
            .filter(media::Column::Id.is_in(ids))
            .all(db)
            .await?
            .into_iter()
            .map(|m| (m.id, m))
            .collect()
    };
    Ok(rows
        .into_iter()
        .map(|r| {
            let m = r.matched_media_id.and_then(|id| matched.get(&id).cloned());
            (r, m)
        })
        .collect())
}

/// The rows of an import in file order, without the words the file has them
/// in: the import job and a page following it read these over and over.
pub async fn items<C: ConnectionTrait>(
    db: &C,
    import_id: Uuid,
) -> Result<Vec<import_item::Model>, ImportExportError> {
    Ok(import_item::Entity::find()
        .select_only()
        .columns(
            import_item::Column::iter().filter(|c| !matches!(c, import_item::Column::Original)),
        )
        .column_as(Expr::cust("NULL::text"), "original")
        .filter(import_item::Column::ImportId.eq(import_id))
        .order_by(import_item::Column::RowNumber, Order::Asc)
        .all(db)
        .await?)
}

/// The row an [`import_item`] holds, as the parser read it.
pub fn row_of(item: &import_item::Model) -> Result<ImportEntry, String> {
    serde_json::from_value(item.raw.clone()).map_err(|e| format!("unreadable import row: {e}"))
}
