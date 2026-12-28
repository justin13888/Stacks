//! The first merge of a link: what the user had watched before it was made is
//! queued for the server, one change per title, in batches, and then where
//! they can resume. The server does the same on its side.
//!
//! Each batch moves the link's cursor in its own transaction, so a merge that
//! was interrupted goes on where it stopped.

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait,
    FromQueryResult, QuerySelect, Statement, TransactionTrait,
};
use uuid::Uuid;

use super::outbox::{self, Queued, To};
use crate::entity::enums::WatchChangeKind;
use crate::entity::{beam_link, beam_link_sync};
use crate::library::positions::{self, Moved};

/// How many titles are queued at once.
pub const BATCH: usize = 100;

#[derive(Debug, FromQueryResult)]
struct WatchedTitle {
    media_id: Uuid,
    episode_id: Option<Uuid>,
    plays: i64,
    watched_at: Option<DateTimeWithTimeZone>,
    logged_at: DateTimeWithTimeZone,
}

/// Queue the link's next batch. Returns whether there may be more.
pub async fn next_batch(db: &DatabaseConnection, link_id: Uuid) -> Result<bool, DbErr> {
    let txn = db.begin().await?;
    let Some(link) = beam_link::Entity::find_by_id(link_id).one(&txn).await? else {
        return Ok(false);
    };
    // The links before the cursor, as a restored backup and a purge do.
    let active = outbox::lock_links(&txn, link.user_id).await?;
    let sync = beam_link_sync::Entity::find_by_id(link_id)
        .lock_exclusive()
        .one(&txn)
        .await?
        .filter(|sync| sync.merged_at.is_none());
    let Some(sync) = sync.filter(|_| active.iter().any(|l| l.id == link_id)) else {
        return Ok(false);
    };
    let titles = watched_after(&txn, &link, sync.merged_through).await?;
    let through = titles.last().map(|t| t.episode_id.unwrap_or(t.media_id));
    let more = titles.len() == BATCH;
    let mut queued: Vec<Queued> = Vec::new();
    if !more {
        let mut stopped = positions::live(&txn, link.user_id).await?;
        stopped.retain(|p| p.link_id != Some(link_id));
        queued.extend(stopped.iter().rev().map(|p| {
            Queued::progress(&Moved {
                media_id: p.media_id,
                episode_id: p.episode_id,
                to: p.point(),
                at: p.changed_at,
                link_id: None,
            })
        }));
    }
    let watched = titles.into_iter().map(|t| Queued {
        media_id: t.media_id,
        episode_id: t.episode_id,
        at: t.watched_at.unwrap_or(t.logged_at),
        kind: WatchChangeKind::Play,
        watched_at: t.watched_at,
        by_hand: false,
        count: Some(i32::try_from(t.plays).unwrap_or(i32::MAX)),
        position: None,
    });
    queued.splice(0..0, watched);
    outbox::queue(&txn, link.user_id, To::Only(link_id), queued).await?;
    beam_link_sync::ActiveModel {
        link_id: Unchanged(link_id),
        merged_through: Set(through.or(sync.merged_through)),
        merged_at: Set((!more).then(crate::db::now)),
        ..Default::default()
    }
    .update(&txn)
    .await?;
    txn.commit().await?;
    Ok(more)
}

/// The next titles in the user's library with a live play that did not come
/// over the link itself, by the id of the episode or movie.
async fn watched_after<C: ConnectionTrait>(
    db: &C,
    link: &beam_link::Model,
    after: Option<Uuid>,
) -> Result<Vec<WatchedTitle>, DbErr> {
    WatchedTitle::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"
        SELECT e.media_id, p.episode_id, count(*) AS plays,
               max(p.watched_at) AS watched_at, max(p.created_at) AS logged_at
        FROM library_entries e
        JOIN watch_runs r ON r.entry_id = e.id
        JOIN plays p ON p.run_id = r.id
        LEFT JOIN beam_events b ON b.id = p.beam_event_id
        WHERE e.user_id = $1 AND e.deleted_at IS NULL AND p.voided_at IS NULL
          AND b.link_id IS DISTINCT FROM $2
          AND ($3::uuid IS NULL OR coalesce(p.episode_id, e.media_id) > $3)
        GROUP BY e.media_id, p.episode_id
        ORDER BY coalesce(p.episode_id, e.media_id)
        LIMIT $4
        "#,
        [
            link.user_id.into(),
            link.id.into(),
            after.into(),
            (BATCH as i64).into(),
        ],
    ))
    .all(db)
    .await
}
