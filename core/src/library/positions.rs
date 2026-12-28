//! Where the user stopped in a movie or an episode, as their linked servers
//! say. Stacks plays nothing, so a user can only clear a position here.
//!
//! There is one for each title and the newest change wins. Watching or
//! unwatching a title clears its position, unless the position is newer. A
//! position does not need its title to be in the library, nor does it add it.
//!
//! Whoever writes one holds the user's links ([`outbox::lock_links`]), as does
//! whoever logs or voids a play, so neither misses what the other is about to
//! commit.

use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, DbErr,
    EntityTrait, QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::LibraryError;
use crate::entity::resume_position::{Column, Entity, Model};
use crate::streaming::outbox::{self, Queued, To};
use crate::streaming::states;

/// Where to resume, in the file it was measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumePoint {
    pub position_ms: i64,
    /// The length of that file, where it is known.
    pub duration_ms: Option<i64>,
}

impl Model {
    /// Where to resume, or `None` once that was cleared.
    pub fn point(&self) -> Option<ResumePoint> {
        self.position_ms.map(|position_ms| ResumePoint {
            position_ms,
            duration_ms: self.duration_ms,
        })
    }
}

/// A movie or, with its show, an episode of the catalog.
pub(crate) type Place = (Uuid, Option<Uuid>);

/// A change of where to resume a title.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moved {
    pub media_id: Uuid,
    pub episode_id: Option<Uuid>,
    /// `None` clears it.
    pub to: Option<ResumePoint>,
    pub at: DateTimeWithTimeZone,
    /// The link that said so.
    pub link_id: Option<Uuid>,
}

/// The position of one title, cleared or not.
pub(crate) async fn find<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    media_id: Uuid,
    episode_id: Option<Uuid>,
) -> Result<Option<Model>, DbErr> {
    let episode = match episode_id {
        Some(id) => Column::EpisodeId.eq(id),
        None => Column::EpisodeId.is_null(),
    };
    Entity::find()
        .filter(Column::UserId.eq(user_id))
        .filter(Column::MediaId.eq(media_id))
        .filter(episode)
        .one(db)
        .await
}

/// Where the user can resume a movie, or the episodes of a show.
pub async fn of_title<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    media_id: Uuid,
) -> Result<Vec<Model>, DbErr> {
    let mut all = live(db, user_id).await?;
    all.retain(|p| p.media_id == media_id);
    Ok(all)
}

/// Everything the user can resume, most recently stopped first.
pub(crate) async fn live<C: ConnectionTrait>(db: &C, user_id: Uuid) -> Result<Vec<Model>, DbErr> {
    Entity::find()
        .filter(Column::UserId.eq(user_id))
        .filter(Column::PositionMs.is_not_null())
        .order_by_desc(Column::ChangedAt)
        .order_by_desc(Column::Id)
        .all(db)
        .await
}

/// Store a change, unless a newer one, or watching or unwatching the title
/// since, is there already. Returns whether it was stored. The caller holds
/// the user's links.
pub(crate) async fn store(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    moved: &Moved,
) -> Result<bool, DbErr> {
    let watched = states::last_change(txn, user_id, moved.media_id, moved.episode_id).await?;
    if watched.is_some_and(|at| at >= moved.at) {
        return Ok(false);
    }
    let stored = txn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
            INSERT INTO resume_positions
                (user_id, media_id, episode_id, position_ms, duration_ms, changed_at, link_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT ON CONSTRAINT resume_positions_title_key DO UPDATE
            SET position_ms = excluded.position_ms, duration_ms = excluded.duration_ms,
                changed_at = excluded.changed_at, link_id = excluded.link_id
            WHERE resume_positions.changed_at < excluded.changed_at
            "#,
            [
                user_id.into(),
                moved.media_id.into(),
                moved.episode_id.into(),
                moved.to.map(|p| p.position_ms).into(),
                moved.to.and_then(|p| p.duration_ms).into(),
                moved.at.into(),
                moved.link_id.into(),
            ],
        ))
        .await?;
    Ok(stored.rows_affected() > 0)
}

/// Have the position at `from`, cleared or not, count for `to`, which is the
/// same title in another row of the catalog. The newest change to either
/// stands, as in [`store`]. The caller holds the user's links.
pub(crate) async fn carry_over(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    from: Place,
    to: Place,
) -> Result<(), DbErr> {
    let Some(old) = find(txn, user_id, from.0, from.1).await? else {
        return Ok(());
    };
    Entity::delete_by_id(old.id).exec(txn).await?;
    let moved = Moved {
        media_id: to.0,
        episode_id: to.1,
        to: old.point(),
        at: old.changed_at,
        link_id: old.link_id,
    };
    store(txn, user_id, &moved).await?;
    Ok(())
}

/// Clear the positions of the titles that `changes` say were watched or
/// unwatched, but for newer ones. Returns whether there were any. The caller
/// holds the user's links.
pub(crate) async fn watched(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    changes: &[(Uuid, Option<Uuid>, DateTimeWithTimeZone)],
    link_id: Option<Uuid>,
) -> Result<bool, DbErr> {
    if changes.is_empty() {
        return Ok(false);
    }
    let mut cleared = false;
    for position in live(txn, user_id).await? {
        let title = (position.media_id, position.episode_id);
        let at = changes
            .iter()
            .filter(|(media_id, episode_id, _)| (*media_id, *episode_id) == title)
            .map(|(_, _, at)| *at)
            .max();
        if let Some(at) = at.filter(|at| *at >= position.changed_at) {
            clear_row(txn, position.id, at, link_id).await?;
            cleared = true;
        }
    }
    Ok(cleared)
}

/// Clear every position of the user's that is no newer than the last play or
/// unwatching of its title. A restored backup can bring either.
pub(crate) async fn drop_watched(txn: &DatabaseTransaction, user_id: Uuid) -> Result<(), DbErr> {
    for p in live(txn, user_id).await? {
        let at = states::last_change(txn, user_id, p.media_id, p.episode_id).await?;
        if let Some(at) = at.filter(|at| *at >= p.changed_at) {
            clear_row(txn, p.id, at, None).await?;
        }
    }
    Ok(())
}

async fn clear_row(
    txn: &DatabaseTransaction,
    id: Uuid,
    at: DateTimeWithTimeZone,
    link_id: Option<Uuid>,
) -> Result<(), DbErr> {
    Entity::update_many()
        .col_expr(Column::PositionMs, Expr::value(None::<i64>))
        .col_expr(Column::DurationMs, Expr::value(None::<i64>))
        .col_expr(Column::ChangedAt, Expr::value(at))
        .col_expr(Column::LinkId, Expr::value(link_id))
        .filter(Column::Id.eq(id))
        .exec(txn)
        .await?;
    Ok(())
}

/// Clear one of the user's positions, here and on their linked servers.
/// Someone else's, and one that is cleared already, is
/// [`LibraryError::PositionNotFound`].
pub async fn clear(
    db: &DatabaseConnection,
    user_id: Uuid,
    position_id: Uuid,
) -> Result<(), LibraryError> {
    let txn = db.begin().await?;
    outbox::lock_links(&txn, user_id).await?;
    let position = Entity::find_by_id(position_id)
        .filter(Column::UserId.eq(user_id))
        .filter(Column::PositionMs.is_not_null())
        .lock_exclusive()
        .one(&txn)
        .await?
        .ok_or(LibraryError::PositionNotFound)?;
    let at = crate::db::now().max(position.changed_at);
    clear_row(&txn, position.id, at, None).await?;
    let cleared = Queued::progress(&Moved {
        media_id: position.media_id,
        episode_id: position.episode_id,
        to: None,
        at,
        link_id: None,
    });
    outbox::queue(&txn, user_id, To::AllBut(None), vec![cleared]).await?;
    txn.commit().await?;
    Ok(())
}
