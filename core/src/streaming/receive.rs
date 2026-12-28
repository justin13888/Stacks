//! Applying what a linked server says was watched and unwatched.
//!
//! Each event is one transaction, which also writes its `beam_events` row, so
//! a repeated one is recognised and one that fails leaves nothing behind.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use futures::StreamExt;
use sea_orm::ActiveValue::{NotSet, Set, Unchanged};
use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::sea_query::LockType;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, DatabaseTransaction, DbErr, EntityTrait,
    QueryFilter, QueryOrder, QuerySelect, TransactionTrait,
};
use uuid::Uuid;

use super::matching::{self, Match};
use super::{Change, Title, WatchChange, outbox};
use crate::entity::enums::{BeamEventOutcome, HeldReason, PlaySource, WatchChangeKind};
use crate::entity::{beam_event, beam_link, library_entry, media, play, user};
use crate::library::service::logging::{self, Received};
use crate::library::{LibraryError, PlayBatch, plays, repo};
use crate::links::LinkRefusal;
use crate::media::{MediaError, MediaId, MediaService, MetadataProvider, catalog};

/// A play logged by hand this close to one of the server's is the same one.
const SAME_PLAY: TimeDelta = TimeDelta::hours(12);

/// How long a delivery may wait for the details of titles that are new to the
/// catalog. The refresh job fetches the rest.
const FETCH_FOR: Duration = Duration::from_secs(5);

/// How many titles are fetched at once.
const FETCHES: usize = 8;

/// Why events were not all taken. The sender keeps them and tries again.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    #[error(transparent)]
    Refused(#[from] LinkRefusal),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

/// Applies the changes linked servers send.
pub struct Receiver {
    db: DatabaseConnection,
    media: MediaService,
}

impl Receiver {
    pub fn new(db: DatabaseConnection, metadata: Arc<dyn MetadataProvider>) -> Self {
        Self {
            media: MediaService::new(db.clone(), metadata),
            db,
        }
    }

    /// Apply `changes`, in order, for the user of `link`. When this succeeds,
    /// every one is applied, held or dropped for good.
    pub async fn receive(
        &self,
        link: &beam_link::Model,
        changes: Vec<WatchChange>,
    ) -> Result<(), ReceiveError> {
        let changes = self.unseen(link.id, changes).await?;
        let missing = self.fetch(link.user_id, &changes).await?;
        for change in changes {
            let txn = self.db.begin().await?;
            receive(&txn, link, change, &missing).await?;
            txn.commit().await?;
        }
        Ok(())
    }

    /// The changes the link has not sent before. A concurrent delivery of the
    /// same one is caught when it is written.
    async fn unseen(
        &self,
        link_id: Uuid,
        mut changes: Vec<WatchChange>,
    ) -> Result<Vec<WatchChange>, DbErr> {
        let ids = changes.iter().map(|c| c.id);
        let seen: HashSet<Uuid> = beam_event::Entity::find()
            .select_only()
            .column(beam_event::Column::EventId)
            .filter(beam_event::Column::LinkId.eq(link_id))
            .filter(beam_event::Column::EventId.is_in(ids))
            .into_tuple()
            .all(&self.db)
            .await?
            .into_iter()
            .collect();
        changes.retain(|c| !seen.contains(&c.id));
        Ok(changes)
    }

    /// Put the titles the catalog lacks into it, outside any transaction.
    /// Returns those their provider does not have.
    async fn fetch(
        &self,
        user_id: Uuid,
        changes: &[WatchChange],
    ) -> Result<HashSet<MediaId>, DbErr> {
        let mut wanted = HashSet::new();
        for change in changes {
            if let Match::Unseen(id) = matching::find(&self.db, user_id, &change.title).await? {
                wanted.insert(id);
            }
        }
        let mut missing = HashSet::new();
        let mut fetches = futures::stream::iter(wanted)
            .map(|id| async move {
                let fetched = self.media.ensure_in_catalog(&id).await;
                (id, fetched)
            })
            .buffer_unordered(FETCHES);
        let all = async {
            while let Some((id, fetched)) = fetches.next().await {
                match fetched {
                    Ok(_) => {}
                    Err(MediaError::NotFound(_)) => {
                        missing.insert(id);
                    }
                    Err(e) => tracing::warn!(media_id = %id, error = %e, "title not fetched"),
                }
            }
        };
        if tokio::time::timeout(FETCH_FOR, all).await.is_err() {
            tracing::info!("titles a linked server sent are left to the refresh job");
        }
        Ok(missing)
    }
}

async fn receive(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    mut change: WatchChange,
    missing: &HashSet<MediaId>,
) -> Result<(), ReceiveError> {
    // A purge waits for this, or is over before it.
    let user = user::Entity::find_by_id(link.user_id)
        .lock(LockType::KeyShare)
        .one(txn)
        .await?
        .ok_or(LinkRefusal::Ended)?;
    if !user.is_active() {
        return Err(LinkRefusal::Suspended.into());
    }
    let now = crate::db::now().to_utc();
    change.at = change.at.min(now);
    if let Change::Play { watched_at, .. } = &mut change.change {
        *watched_at = watched_at.map(|at| at.min(now));
    }
    let id = Uuid::now_v7();
    let added = beam_event::Entity::insert(beam_event::ActiveModel {
        id: Set(id),
        link_id: Set(link.id),
        event_id: Set(change.id),
        kind: Set(match change.change {
            Change::Play { .. } => WatchChangeKind::Play,
            Change::Unwatched => WatchChangeKind::Unwatched,
        }),
        at: Set(change.at.into()),
        outcome: Set(BeamEventOutcome::Ignored),
        media_id: Set(None),
        episode_id: Set(None),
        held: Set(None),
        held_reason: Set(None),
        created_at: NotSet,
        updated_at: NotSet,
    })
    .on_conflict_do_nothing_on([beam_event::Column::LinkId, beam_event::Column::EventId])
    .exec_without_returning(txn)
    .await?;
    if !matches!(added, sea_orm::TryInsertResult::Inserted(n) if n > 0) {
        return Ok(());
    }
    let media = match matching::find(txn, link.user_id, &change.title).await? {
        Match::Title(media) => *media,
        Match::Unseen(id) if !missing.contains(&id) => {
            catalog::insert_placeholder(txn, &id, "not fetched yet").await?
        }
        Match::Unseen(_) => return hold(txn, id, &change, HeldReason::NoMatch).await,
        Match::Held(reason) => return hold(txn, id, &change, reason).await,
    };
    apply(txn, link, id, &change, &media).await
}

/// Keep an event whose title matches nothing exactly.
async fn hold(
    txn: &DatabaseTransaction,
    event_id: Uuid,
    change: &WatchChange,
    reason: HeldReason,
) -> Result<(), ReceiveError> {
    let held = serde_json::to_value(change).map_err(|e| DbErr::Json(e.to_string()))?;
    beam_event::ActiveModel {
        id: Unchanged(event_id),
        outcome: Set(BeamEventOutcome::Held),
        held: Set(Some(held)),
        held_reason: Set(Some(reason)),
        ..Default::default()
    }
    .update(txn)
    .await?;
    Ok(())
}

/// Apply the event `event_id` to the title it was matched to.
async fn apply(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    event_id: Uuid,
    change: &WatchChange,
    media: &media::Model,
) -> Result<(), ReceiveError> {
    let (episode_id, batch) = match &change.title {
        Title::Movie { .. } => (None, PlayBatch::Movie),
        Title::Episode { season, number, .. } => {
            let episode = catalog::ensure_episode(txn, media.id, *season, *number).await?;
            let batch = PlayBatch::Episodes(vec![(*season, *number)]);
            (Some(episode.id), batch)
        }
    };
    let entry = repo::lock_entry(txn, link.user_id, media.id).await?;
    let applied = match (&change.change, entry) {
        // What the user deleted stays as they left it.
        (_, Some(entry)) if entry.deleted_at.is_some() => false,
        (Change::Unwatched, None) => false,
        (Change::Unwatched, Some(entry)) => {
            unwatch(txn, link.id, &entry, episode_id, change.at.into()).await?
        }
        (
            Change::Play {
                watched_at,
                by_hand,
                count,
            },
            entry,
        ) => {
            let received = Received {
                link_id: link.id,
                event_id,
                at: change.at.into(),
                watched_at: watched_at.map(Into::into),
                by_hand: *by_hand,
                count: *count,
            };
            let title = Watched {
                user_id: link.user_id,
                media,
                entry,
                episode_id,
            };
            title.log(txn, batch, received).await?
        }
    };
    beam_event::ActiveModel {
        id: Unchanged(event_id),
        media_id: Set(Some(media.id)),
        episode_id: Set(episode_id),
        outcome: Set(if applied {
            BeamEventOutcome::Applied
        } else {
            BeamEventOutcome::Ignored
        }),
        ..Default::default()
    }
    .update(txn)
    .await?;
    Ok(())
}

/// The title of a play a server sent, in the user's library or new to it.
struct Watched<'a> {
    user_id: Uuid,
    media: &'a media::Model,
    entry: Option<library_entry::Model>,
    episode_id: Option<Uuid>,
}

impl Watched<'_> {
    /// Log the play, unless the library has it already. Returns whether it
    /// was added.
    async fn log(
        &self,
        txn: &DatabaseTransaction,
        batch: PlayBatch,
        received: Received,
    ) -> Result<bool, ReceiveError> {
        let known = match &self.entry {
            Some(entry) => plays::plays_of_title(txn, entry.id, self.episode_id).await?,
            None => Vec::new(),
        };
        let watched = known.iter().any(|p| p.voided_at.is_none());
        if (received.count.is_some() && watched) || logged_by_hand(&known, &received) {
            return Ok(false);
        }
        let undone = self.undone(txn, &known, &received).await?;
        let Some(undone) = undone else {
            logging::log_received(txn, self.user_id, self.media, batch, received).await?;
            return Ok(true);
        };
        let Some(entry) = self.entry.as_ref().filter(|_| received.count.is_none()) else {
            return Ok(false);
        };
        let Some(run) = repo::current_run(txn, entry.id).await? else {
            return Ok(false);
        };
        logging::log_undone(txn, entry, &run, self.episode_id, received, undone).await?;
        Ok(true)
    }

    /// When the play was undone, if a newer change to its title that did so
    /// was here first: the same link's unwatching, or the void of the title's
    /// last live play.
    async fn undone(
        &self,
        txn: &DatabaseTransaction,
        known: &[play::Model],
        received: &Received,
    ) -> Result<Option<DateTimeWithTimeZone>, DbErr> {
        let episode = match self.episode_id {
            Some(id) => beam_event::Column::EpisodeId.eq(id),
            None => beam_event::Column::EpisodeId.is_null(),
        };
        let unwatched = beam_event::Entity::find()
            .filter(beam_event::Column::LinkId.eq(received.link_id))
            .filter(beam_event::Column::Kind.eq(WatchChangeKind::Unwatched))
            .filter(beam_event::Column::MediaId.eq(self.media.id))
            .filter(episode)
            .filter(beam_event::Column::At.gt(received.at))
            .order_by_desc(beam_event::Column::At)
            .one(txn)
            .await?
            .map(|e| e.at);
        let voided = if known.iter().all(|p| p.voided_at.is_some()) {
            known.iter().filter_map(|p| p.voided_at).max()
        } else {
            None
        };
        Ok(unwatched.max(voided.filter(|at| *at > received.at)))
    }
}

/// Whether the user logged this very play here, by hand.
fn logged_by_hand(known: &[play::Model], received: &Received) -> bool {
    let theirs = received.watched_at.unwrap_or(received.at);
    known
        .iter()
        .filter(|p| p.voided_at.is_none())
        .filter(|p| matches!(p.source, PlaySource::Manual | PlaySource::Bulk))
        .any(|p| (p.watched_at.unwrap_or(p.created_at) - theirs).abs() <= SAME_PLAY)
}

/// Void the link's plays of a title that are older than `at`. One the user
/// restored after that is newer. Returns whether there were any.
async fn unwatch(
    txn: &DatabaseTransaction,
    link_id: Uuid,
    entry: &library_entry::Model,
    episode_id: Option<Uuid>,
    at: DateTimeWithTimeZone,
) -> Result<bool, ReceiveError> {
    let mut live = plays::plays_of_title(txn, entry.id, episode_id).await?;
    live.retain(|p| p.voided_at.is_none());
    let events: Vec<Uuid> = live.iter().filter_map(|p| p.beam_event_id).collect();
    let older: HashSet<Uuid> = beam_event::Entity::find()
        .filter(beam_event::Column::Id.is_in(events))
        .filter(beam_event::Column::LinkId.eq(link_id))
        .filter(beam_event::Column::At.lte(at))
        .all(txn)
        .await?
        .into_iter()
        .map(|e| e.id)
        .collect();
    live.retain(|p| {
        let restored = p.updated_at > p.created_at && p.updated_at > at;
        p.beam_event_id.is_some_and(|e| older.contains(&e)) && !restored
    });
    for play in &live {
        logging::void(txn, entry, play, at).await?;
    }
    if !live.is_empty() {
        outbox::voided(txn, entry, episode_id, at, Some(link_id)).await?;
    }
    Ok(!live.is_empty())
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn play(source: PlaySource, watched_at: Option<DateTimeWithTimeZone>) -> play::Model {
        let now = crate::db::now();
        play::Model {
            id: Uuid::now_v7(),
            run_id: Uuid::now_v7(),
            episode_id: None,
            watched_at,
            source,
            import_id: None,
            beam_event_id: None,
            voided_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn a_play_logged_by_hand_within_twelve_hours_is_the_same_one() {
        let at: DateTimeWithTimeZone = Utc::now().into();
        let received = Received {
            link_id: Uuid::now_v7(),
            event_id: Uuid::now_v7(),
            at,
            watched_at: Some(at),
            by_hand: false,
            count: None,
        };
        let same = |play: play::Model| logged_by_hand(&[play], &received);
        for apart in [SAME_PLAY, -SAME_PLAY] {
            assert!(same(play(PlaySource::Manual, Some(at + apart))));
            assert!(same(play(PlaySource::Bulk, Some(at + apart))));
            let further = apart + apart / 1000;
            assert!(!same(play(PlaySource::Manual, Some(at + further))));
        }
        // Undated, it was watched when it was logged.
        assert!(same(play(PlaySource::Manual, None)));
        assert!(!same(play(PlaySource::Import, Some(at))));
        assert!(!same(play(PlaySource::Beam, Some(at))));
        let mut voided = play(PlaySource::Manual, Some(at));
        voided.voided_at = Some(at);
        assert!(!same(voided));
    }
}
