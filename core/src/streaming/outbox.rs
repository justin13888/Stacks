//! What changed here, queued for the user's linked servers in the transaction
//! of the change.
//!
//! Whoever queues for a link holds its row until the transaction ends, so a
//! link's changes are numbered in the order they were committed. The links are
//! the last rows a transaction locks, but for their `beam_link_sync` rows, and
//! in the order of their ids, so two that wait for each other cannot meet here.
//! Resume positions are only written under that lock ([`positions`]).

use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::sea_query::LockType;
use sea_orm::{
    ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    QueryTrait,
};
use uuid::Uuid;

use crate::entity::enums::{LinkState, WatchChangeKind};
use crate::entity::{beam_link, beam_link_sync, beam_outbox, library_entry, play};
use crate::library::ResumePoint;
use crate::library::positions::{self, Moved};
use crate::library::service::logging::Received;
use crate::library::{plays, repo};

/// Which of a user's links a change goes to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum To {
    /// All, except the one it came from.
    AllBut(Option<Uuid>),
    Only(Uuid),
}

/// A change to a title of the catalog.
#[derive(Debug, Clone)]
pub(crate) struct Queued {
    pub media_id: Uuid,
    pub episode_id: Option<Uuid>,
    pub at: DateTimeWithTimeZone,
    pub kind: WatchChangeKind,
    pub watched_at: Option<DateTimeWithTimeZone>,
    pub by_hand: bool,
    pub count: Option<i32>,
    /// Where to resume, in a change of that.
    pub position: Option<ResumePoint>,
}

impl Queued {
    /// A play logged here.
    pub fn play(media_id: Uuid, play: &play::Model) -> Self {
        Self {
            media_id,
            episode_id: play.episode_id,
            at: play.created_at,
            kind: WatchChangeKind::Play,
            watched_at: play.watched_at,
            by_hand: true,
            count: None,
            position: None,
        }
    }

    /// A change of where to resume.
    pub fn progress(moved: &Moved) -> Self {
        Self {
            media_id: moved.media_id,
            episode_id: moved.episode_id,
            at: moved.at,
            kind: WatchChangeKind::Progress,
            watched_at: None,
            by_hand: false,
            count: None,
            position: moved.to,
        }
    }

    /// A play another linked server sent, passed on as it was.
    pub fn received(media_id: Uuid, play: &play::Model, from: &Received) -> Self {
        Self {
            at: from.at,
            by_hand: from.by_hand,
            count: from.count,
            ..Self::play(media_id, play)
        }
    }
}

/// The user's active links, held until the transaction ends.
pub(crate) async fn lock_links(
    txn: &DatabaseTransaction,
    user_id: Uuid,
) -> Result<Vec<beam_link::Model>, DbErr> {
    beam_link::Entity::find()
        .filter(beam_link::Column::UserId.eq(user_id))
        .filter(beam_link::Column::State.eq(LinkState::Active))
        .order_by_asc(beam_link::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .all(txn)
        .await
}

/// Queue `changes`, oldest first, for the user's active links. What they say
/// was watched or unwatched loses its resume position, as it does on the
/// servers that are told. Of the positions that wait, only the latest of each
/// title is kept.
pub(crate) async fn queue(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    to: To,
    changes: Vec<Queued>,
) -> Result<(), DbErr> {
    if changes.is_empty() {
        return Ok(());
    }
    let links = lock_links(txn, user_id).await?;
    if let To::AllBut(from) = to {
        let watched: Vec<_> = changes
            .iter()
            .filter(|c| c.kind != WatchChangeKind::Progress)
            .map(|c| (c.media_id, c.episode_id, c.at))
            .collect();
        positions::watched(txn, user_id, &watched, from).await?;
    }
    for link in links {
        let wanted = match to {
            To::AllBut(from) => from != Some(link.id),
            To::Only(id) => id == link.id,
        };
        if !wanted {
            continue;
        }
        for c in &changes {
            if c.kind == WatchChangeKind::Progress {
                drop_waiting(txn, link.id, c).await?;
            }
        }
        for chunk in changes.chunks(crate::db::INSERT_CHUNK) {
            let rows = chunk.iter().map(|c| beam_outbox::ActiveModel {
                id: Set(Uuid::now_v7()),
                link_id: Set(link.id),
                seq: NotSet,
                kind: Set(c.kind),
                media_id: Set(c.media_id),
                episode_id: Set(c.episode_id),
                at: Set(c.at),
                watched_at: Set(c.watched_at),
                by_hand: Set(c.by_hand),
                play_count: Set(c.count),
                position_ms: Set(c.position.map(|p| p.position_ms)),
                duration_ms: Set(c.position.and_then(|p| p.duration_ms)),
                sent_at: Set(None),
                created_at: NotSet,
            });
            beam_outbox::Entity::insert_many(rows)
                .exec_without_returning(txn)
                .await?;
        }
    }
    Ok(())
}

/// Forget the position of a title that `newer` takes the place of.
async fn drop_waiting(
    txn: &DatabaseTransaction,
    link_id: Uuid,
    newer: &Queued,
) -> Result<(), DbErr> {
    let episode = match newer.episode_id {
        Some(id) => beam_outbox::Column::EpisodeId.eq(id),
        None => beam_outbox::Column::EpisodeId.is_null(),
    };
    beam_outbox::Entity::delete_many()
        .filter(beam_outbox::Column::LinkId.eq(link_id))
        .filter(beam_outbox::Column::Kind.eq(WatchChangeKind::Progress))
        .filter(beam_outbox::Column::MediaId.eq(newer.media_id))
        .filter(episode)
        .filter(beam_outbox::Column::SentAt.is_null())
        .exec(txn)
        .await?;
    Ok(())
}

/// A play of an entry was voided as of `at`: a title left without a live one
/// is unwatched, on every linked server but the one that said so.
pub(crate) async fn voided(
    txn: &DatabaseTransaction,
    entry: &library_entry::Model,
    episode_id: Option<Uuid>,
    at: DateTimeWithTimeZone,
    from: Option<Uuid>,
) -> Result<(), DbErr> {
    if watched(txn, entry, episode_id).await? {
        return Ok(());
    }
    let unwatched = Queued {
        media_id: entry.media_id,
        episode_id,
        at,
        kind: WatchChangeKind::Unwatched,
        watched_at: None,
        by_hand: false,
        count: None,
        position: None,
    };
    queue(txn, entry.user_id, To::AllBut(from), vec![unwatched]).await
}

/// A voided play is about to count again, as of `at`: a title without a live
/// one is watched again.
pub(crate) async fn restored(
    txn: &DatabaseTransaction,
    entry: &library_entry::Model,
    play: &play::Model,
    at: DateTimeWithTimeZone,
) -> Result<(), DbErr> {
    if watched(txn, entry, play.episode_id).await? {
        return Ok(());
    }
    let again = Queued {
        at,
        ..Queued::play(entry.media_id, play)
    };
    queue(txn, entry.user_id, To::AllBut(None), vec![again]).await
}

/// A backup was restored, which voided `plays` and brought others that no
/// transaction queued: titles left without a play are unwatched, and the first
/// merge of the user's links starts anew. The links are held from here on, for
/// the resume positions that follow.
pub(crate) async fn backup_restored(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    voids: &[play::Model],
) -> Result<(), DbErr> {
    // Every entry is locked before any link is.
    let mut titles = Vec::with_capacity(voids.len());
    for play in voids {
        let entry = repo::lock_entry_of_play(txn, user_id, play.id).await?;
        titles.extend(entry.zip(play.voided_at).map(|(e, at)| (e, play, at)));
    }
    for (entry, play, at) in titles {
        voided(txn, &entry, play.episode_id, at, None).await?;
    }
    lock_links(txn, user_id).await?;
    let links = beam_link::Entity::find()
        .select_only()
        .column(beam_link::Column::Id)
        .filter(beam_link::Column::UserId.eq(user_id))
        .into_query();
    beam_link_sync::Entity::delete_many()
        .filter(beam_link_sync::Column::LinkId.in_subquery(links))
        .exec(txn)
        .await?;
    Ok(())
}

/// Whether the entry's movie, or one of its episodes, has a live play.
async fn watched(
    txn: &DatabaseTransaction,
    entry: &library_entry::Model,
    episode_id: Option<Uuid>,
) -> Result<bool, DbErr> {
    let plays = plays::plays_of_title(txn, entry.id, episode_id).await?;
    Ok(plays.iter().any(|p| p.voided_at.is_none()))
}
