//! Where a linked server says a title can be resumed, and what it says that
//! clears that. The user's other linked servers hear of both.

use sea_orm::sea_query::{Condition, Expr, IntoCondition, SimpleExpr};
use sea_orm::{ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::outbox::{self, Queued, To};
use crate::entity::enums::WatchChangeKind;
use crate::entity::{beam_event, beam_link};
use crate::library::positions::{self, Moved};

/// Store the position of the event `event_id`, unless a newer change was here
/// first. Returns whether it was stored.
pub(super) async fn store(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    event_id: Uuid,
    moved: &Moved,
) -> Result<bool, DbErr> {
    outbox::lock_links(txn, link.user_id).await?;
    let stored = positions::store(txn, link.user_id, moved).await?;
    if stored {
        pass_on(txn, link, moved).await?;
    }
    let title = Condition::all()
        .add(beam_event::Column::MediaId.eq(moved.media_id))
        .add(of_episode(moved.episode_id));
    drop_positions(txn, event_id, title).await?;
    Ok(stored)
}

/// The title was finished or unwatched, which clears its position. What was
/// passed on of that cleared it already; a play that was here before, or a
/// title that is still watched, is not passed on.
pub(super) async fn ended(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    cleared: &Moved,
) -> Result<(), DbErr> {
    outbox::lock_links(txn, link.user_id).await?;
    let title = [(cleared.media_id, cleared.episode_id, cleared.at)];
    if positions::watched(txn, link.user_id, &title, Some(link.id)).await? {
        pass_on(txn, link, cleared).await?;
    }
    Ok(())
}

/// Forget an event if it is a position. Returns whether it was one.
pub(super) async fn forget(txn: &DatabaseTransaction, event_id: Uuid) -> Result<bool, DbErr> {
    let position = beam_event::Entity::delete_many()
        .filter(beam_event::Column::Id.eq(event_id))
        .filter(beam_event::Column::Kind.eq(WatchChangeKind::Progress))
        .exec(txn)
        .await?;
    Ok(position.rows_affected > 0)
}

/// Of the positions held for `title`, only the latest matters.
pub(super) async fn forget_held(
    txn: &DatabaseTransaction,
    latest: Uuid,
    title: serde_json::Value,
) -> Result<(), DbErr> {
    let of_title = Expr::cust_with_values("held -> 'title' = $1", [title]);
    drop_positions(txn, latest, of_title.into_condition()).await
}

/// Forget the link's other positions among the events `which` selects, unless
/// they are newer than the event `latest`.
async fn drop_positions(
    txn: &DatabaseTransaction,
    latest: Uuid,
    which: Condition,
) -> Result<(), DbErr> {
    let Some(latest) = beam_event::Entity::find_by_id(latest).one(txn).await? else {
        return Ok(());
    };
    beam_event::Entity::delete_many()
        .filter(beam_event::Column::LinkId.eq(latest.link_id))
        .filter(beam_event::Column::Kind.eq(WatchChangeKind::Progress))
        .filter(beam_event::Column::Id.ne(latest.id))
        .filter(beam_event::Column::At.lte(latest.at))
        .filter(which)
        .exec(txn)
        .await?;
    Ok(())
}

/// Tell the user's other linked servers where to resume.
async fn pass_on(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    moved: &Moved,
) -> Result<(), DbErr> {
    let to = To::AllBut(Some(link.id));
    outbox::queue(txn, link.user_id, to, vec![Queued::progress(moved)]).await
}

/// The events of an episode or, without one, of a movie.
pub(super) fn of_episode(episode_id: Option<Uuid>) -> SimpleExpr {
    match episode_id {
        Some(id) => beam_event::Column::EpisodeId.eq(id),
        None => beam_event::Column::EpisodeId.is_null(),
    }
}
