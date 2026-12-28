//! Applying what a linked server says was watched, unwatched and stopped at.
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

use super::matching::{self, Match, Renumbered, Season};
use super::progress::{self, of_episode};
use super::{Change, Title, WatchChange, outbox};
use crate::entity::enums::{BeamEventOutcome, HeldReason, PlaySource, WatchChangeKind};
use crate::entity::{beam_event, beam_link, library_entry, media, play, user};
use crate::jobs::handlers::metadata_refresh;
use crate::library::positions::Moved;
use crate::library::service::logging::{self, Received};
use crate::library::{LibraryError, PlayBatch, plays, repo};
use crate::links::LinkRefusal;
use crate::media::anime_match::store;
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
    pub(super) db: DatabaseConnection,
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
    pub(super) async fn fetch(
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
    lock_user(txn, link.user_id).await?;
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
        kind: Set(change.change.kind()),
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
    settle(txn, link, id, change, missing).await
}

/// Lock the user a link belongs to, against a purge: it waits for this, or is
/// over before it.
pub(super) async fn lock_user(
    txn: &DatabaseTransaction,
    user_id: Uuid,
) -> Result<(), ReceiveError> {
    let user = user::Entity::find_by_id(user_id)
        .lock(LockType::KeyShare)
        .one(txn)
        .await?
        .ok_or(LinkRefusal::Ended)?;
    match user.is_active() {
        true => Ok(()),
        false => Err(LinkRefusal::Suspended.into()),
    }
}

/// Apply the event `event_id` to the title it means, or hold it.
pub(super) async fn settle(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    event_id: Uuid,
    change: WatchChange,
    missing: &HashSet<MediaId>,
) -> Result<(), ReceiveError> {
    let mut found = matching::find(txn, link.user_id, &change.title).await?;
    while let Match::Unseen(id) = found {
        if missing.contains(&id) {
            found = Match::Held(HeldReason::NoMatch, None);
            break;
        }
        catalog::insert_placeholder(txn, &id, "not fetched yet").await?;
        // An anime's episode may be in another title yet.
        found = matching::find(txn, link.user_id, &change.title).await?;
    }
    match found {
        Match::Title(media, at) => apply(txn, link, event_id, &change, &media, at).await,
        Match::Waiting(Season {
            media_id,
            season,
            exact,
        }) => {
            if store::wait_for(txn, media_id, season, exact).await? {
                metadata_refresh::match_anime(txn).await?;
            }
            let waiting = HeldReason::Waiting;
            hold(txn, event_id, &change, waiting, Some(media_id)).await
        }
        Match::Held(reason, media_id) => hold(txn, event_id, &change, reason, media_id).await,
        Match::Dismissed => ignore(txn, event_id).await,
        // The loop above leaves none.
        Match::Unseen(_) => hold(txn, event_id, &change, HeldReason::NoMatch, None).await,
    }
}

/// Leave an event out for good. A position is not even remembered: there may be
/// one every half a minute, and repeating it changes nothing either.
pub(super) async fn ignore(txn: &DatabaseTransaction, event_id: Uuid) -> Result<(), ReceiveError> {
    if progress::forget(txn, event_id).await? {
        return Ok(());
    }
    beam_event::ActiveModel {
        id: Unchanged(event_id),
        outcome: Set(BeamEventOutcome::Ignored),
        held: Set(None),
        held_reason: Set(None),
        ..Default::default()
    }
    .update(txn)
    .await?;
    Ok(())
}

/// Keep an event whose title matches nothing exactly, with the show whose
/// season says so.
async fn hold(
    txn: &DatabaseTransaction,
    event_id: Uuid,
    change: &WatchChange,
    reason: HeldReason,
    media_id: Option<Uuid>,
) -> Result<(), ReceiveError> {
    let held = serde_json::to_value(change).map_err(|e| DbErr::Json(e.to_string()))?;
    if change.change.kind() == WatchChangeKind::Progress {
        progress::forget_held(txn, event_id, held["title"].clone()).await?;
    }
    beam_event::ActiveModel {
        id: Unchanged(event_id),
        media_id: Set(media_id),
        outcome: Set(BeamEventOutcome::Held),
        held: Set(Some(held)),
        held_reason: Set(Some(reason)),
        ..Default::default()
    }
    .update(txn)
    .await?;
    Ok(())
}

/// Apply the event `event_id` to the title it was matched to, where its
/// episode is `at`.
pub(super) async fn apply(
    txn: &DatabaseTransaction,
    link: &beam_link::Model,
    event_id: Uuid,
    change: &WatchChange,
    media: &media::Model,
    at: Renumbered,
) -> Result<(), ReceiveError> {
    let others = matching::others(txn, &change.title, media.id).await?;
    let mut title = change.title.clone();
    title.renumber(at);
    let (episode_id, batch) = match &title {
        Title::Movie { .. } => (None, PlayBatch::Movie),
        Title::Episode { season, number, .. } => {
            let episode = catalog::ensure_episode(txn, media.id, *season, *number).await?;
            let batch = PlayBatch::Episodes(vec![(*season, *number)]);
            (Some(episode.id), batch)
        }
    };
    let entry = repo::lock_entry(txn, link.user_id, media.id).await?;
    let moved = |to| Moved {
        media_id: media.id,
        episode_id,
        to,
        at: change.at.into(),
        link_id: Some(link.id),
    };
    let applied = match (&change.change, entry) {
        // Where to resume a title has nothing to do with the library.
        (Change::Progress { position }, _) => {
            let moved = moved(*position);
            progress::store(txn, link, event_id, &moved, &others).await?
        }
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
    if change.change.kind() != WatchChangeKind::Progress {
        progress::ended(txn, link, &moved(None), &others).await?;
    }
    beam_event::ActiveModel {
        id: Unchanged(event_id),
        media_id: Set(Some(media.id)),
        episode_id: Set(episode_id),
        outcome: Set(if applied {
            BeamEventOutcome::Applied
        } else {
            BeamEventOutcome::Ignored
        }),
        held: Set(None),
        held_reason: Set(None),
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
        if received.count.is_some() {
            return Ok(false);
        }
        let (user, episode) = (self.user_id, self.episode_id);
        logging::log_undone(txn, user, self.media, episode, batch, received, undone).await?;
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
        let unwatched = beam_event::Entity::find()
            .filter(beam_event::Column::LinkId.eq(received.link_id))
            .filter(beam_event::Column::Kind.eq(WatchChangeKind::Unwatched))
            .filter(beam_event::Column::MediaId.eq(self.media.id))
            .filter(of_episode(self.episode_id))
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
