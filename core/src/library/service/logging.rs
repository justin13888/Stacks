//! Logging and voiding plays inside the caller's transaction, whether the user
//! did it here or on a linked server. Both also queue the change for the
//! user's other linked servers ([`outbox`]).

use std::collections::{HashMap, HashSet};

use sea_orm::DatabaseTransaction;
use sea_orm::prelude::DateTimeWithTimeZone;
use uuid::Uuid;

use super::PlayBatch;
use super::writes::{after_previous, ensure_entry, insert_run, set_status, start_by, today};
use crate::entity::enums::{DatePrecision, EntryEventKind, EntryStatus, MediaKind, PlaySource};
use crate::entity::{library_entry, media, play};
use crate::library::patch::RunDate;
use crate::library::{LibraryError, completion, events, plays, repo};
use crate::media::catalog;
use crate::streaming::outbox::{self, Queued, To};

/// When and how a batch of plays was watched.
pub(crate) struct Stamp {
    pub watched_at: Option<DateTimeWithTimeZone>,
    pub on: Option<RunDate>,
    pub source: PlaySource,
    pub import_id: Option<Uuid>,
    /// Where a play with the source `beam` came from.
    pub received: Option<Received>,
}

/// The event of a linked server's that a play came with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Received {
    pub link_id: Uuid,
    /// Its row in `beam_events`.
    pub event_id: Uuid,
    pub at: DateTimeWithTimeZone,
    pub watched_at: Option<DateTimeWithTimeZone>,
    pub by_hand: bool,
    pub count: Option<i32>,
}

impl Received {
    /// The play it makes in `run`.
    fn play(&self, run_id: Uuid, episode_id: Option<Uuid>) -> play::Model {
        let now = crate::db::now();
        play::Model {
            id: Uuid::now_v7(),
            run_id,
            episode_id,
            watched_at: self.watched_at,
            source: PlaySource::Beam,
            import_id: None,
            beam_event_id: Some(self.event_id),
            voided_at: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Log a play a linked server sent. The runs are dated by the day it was
/// watched or, when nobody said, marked watched. One from before the previous
/// run finished says nothing of the current run, and changes no date.
pub(crate) async fn log_received(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    media: &media::Model,
    batch: PlayBatch,
    received: Received,
) -> Result<Vec<play::Model>, LibraryError> {
    let day = RunDate {
        date: received
            .watched_at
            .unwrap_or(received.at)
            .to_utc()
            .date_naive(),
        precision: DatePrecision::Day,
    };
    let run = match repo::lock_entry(txn, user_id, media.id).await? {
        Some(entry) => repo::current_run(txn, entry.id).await?,
        None => None,
    };
    let on = match run {
        Some(run) => match after_previous(txn, &run, day).await {
            Ok(()) => Some(day),
            Err(LibraryError::RunDatesOutOfOrder) => None,
            Err(e) => return Err(e),
        },
        None => Some(day),
    };
    let stamp = Stamp {
        watched_at: received.watched_at,
        on,
        source: PlaySource::Beam,
        import_id: None,
        received: Some(received),
    };
    log(txn, user_id, media, batch, stamp).await
}

/// Add a play a linked server sent late, which had been undone at `undone`
/// already. In a run that is there it is history, and changes nothing else. A
/// title without one ends as it does when the play comes first: logged, then
/// undone. The user's other linked servers are told both.
pub(crate) async fn log_undone(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    media: &media::Model,
    episode_id: Option<Uuid>,
    batch: PlayBatch,
    received: Received,
    undone: DateTimeWithTimeZone,
) -> Result<(), LibraryError> {
    let run = match repo::lock_entry(txn, user_id, media.id).await? {
        Some(entry) => repo::current_run(txn, entry.id).await?,
        None => None,
    };
    let from = Some(received.link_id);
    let logged = match run {
        Some(run) => {
            let play = received.play(run.id, episode_id);
            plays::insert_plays(txn, std::slice::from_ref(&play)).await?;
            let kind = EntryEventKind::PlayLogged;
            events::record_many(txn, user_id, kind, &[(run.entry_id, &play)]).await?;
            let queued = Queued::received(media.id, &play, &received);
            outbox::queue(txn, user_id, To::AllBut(from), vec![queued]).await?;
            vec![play]
        }
        None => log_received(txn, user_id, media, batch, received).await?,
    };
    let entry = repo::lock_entry(txn, user_id, media.id)
        .await?
        .ok_or(LibraryError::NotFound)?;
    for play in &logged {
        void(txn, &entry, play, undone).await?;
        outbox::voided(txn, &entry, play.episode_id, undone, from).await?;
    }
    Ok(())
}

/// Void a live play as of `at`, with its event.
pub(crate) async fn void(
    txn: &DatabaseTransaction,
    entry: &library_entry::Model,
    play: &play::Model,
    at: DateTimeWithTimeZone,
) -> Result<play::Model, LibraryError> {
    let after = plays::void_play(txn, play.id, at).await?;
    events::record(
        txn,
        entry.id,
        entry.user_id,
        EntryEventKind::PlayVoided,
        Some(play),
        Some(&after),
    )
    .await?;
    Ok(after)
}

/// What [`LibraryService::log_plays`](super::LibraryService::log_plays) and
/// [`log_plays_on`](super::LibraryService::log_plays_on) do.
pub(super) async fn log(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    media: &media::Model,
    batch: PlayBatch,
    stamp: Stamp,
) -> Result<Vec<play::Model>, LibraryError> {
    let Stamp {
        watched_at,
        on,
        source,
        import_id,
        received,
    } = stamp;
    let (episodes, skip_watched) = match batch {
        PlayBatch::Movie if media.kind == MediaKind::Movie => (vec![None], false),
        PlayBatch::Movie => return Err(LibraryError::NotAMovie),
        _ if media.kind != MediaKind::Show => return Err(LibraryError::NotAShow),
        PlayBatch::Episodes(e) => (e.into_iter().map(Some).collect::<Vec<_>>(), false),
        PlayBatch::Unwatched(e) => (e.into_iter().map(Some).collect::<Vec<_>>(), true),
    };
    let mut episode_ids = episode_ids(txn, media, &episodes).await?;
    // A trashed entry counts too: `ensure_entry` restores it with the same
    // current run, so what that run has seen is still seen.
    if skip_watched
        && let Some(entry) = repo::lock_entry(txn, user_id, media.id).await?
        && let Some(run) = repo::current_run(txn, entry.id).await?
    {
        let seen: HashSet<Uuid> = plays::live_plays_in_runs(txn, &[run.id])
            .await?
            .into_iter()
            .filter_map(|p| p.episode_id)
            .collect();
        episode_ids.retain(|e| e.is_none_or(|id| !seen.contains(&id)));
    }
    if episode_ids.is_empty() {
        return Ok(Vec::new());
    }
    let (mut entry, _) = ensure_entry(txn, user_id, media.id, EntryStatus::Watching, on).await?;
    if entry.status == EntryStatus::Planning {
        entry = set_status(txn, user_id, entry, EntryStatus::Watching, on).await?;
    }
    let run = match repo::current_run(txn, entry.id).await? {
        Some(r) => r,
        None => {
            let started = on.unwrap_or_else(today);
            insert_run(txn, user_id, entry.id, 1, Some(started), None).await?
        }
    };
    if let Some(on) = on {
        start_by(txn, user_id, &run, on).await?;
    }
    let now = crate::db::now();
    let logged: Vec<play::Model> = episode_ids
        .into_iter()
        .map(|episode_id| match &received {
            Some(received) => received.play(run.id, episode_id),
            None => play::Model {
                id: Uuid::now_v7(),
                run_id: run.id,
                episode_id,
                watched_at,
                source,
                import_id,
                beam_event_id: None,
                voided_at: None,
                created_at: now,
                updated_at: now,
            },
        })
        .collect();
    plays::insert_plays(txn, &logged).await?;
    let afters: Vec<(Uuid, &play::Model)> = logged.iter().map(|p| (entry.id, p)).collect();
    events::record_many(txn, user_id, EntryEventKind::PlayLogged, &afters).await?;
    // A received play without a day belongs to an earlier run.
    let current = received.is_none() || on.is_some();
    if current && completion::completes(txn, media, &entry, &run, &logged, on).await? {
        let done = completion::finished_on(txn, user_id, &run, on, watched_at).await?;
        set_status(txn, user_id, entry, EntryStatus::Completed, done).await?;
    }
    let queued = logged.iter().map(|p| match &received {
        Some(r) => Queued::received(media.id, p, r),
        None => Queued::play(media.id, p),
    });
    let to = To::AllBut(received.map(|r| r.link_id));
    outbox::queue(txn, user_id, to, queued.collect()).await?;
    Ok(logged)
}

/// The catalog's id of each episode, made where it has none yet. A movie's
/// `None` stays one.
async fn episode_ids(
    txn: &DatabaseTransaction,
    media: &media::Model,
    episodes: &[Option<(i32, i32)>],
) -> Result<Vec<Option<Uuid>>, LibraryError> {
    let index: HashMap<(i32, i32), Uuid> = catalog::episodes_of_many(txn, &[media.id])
        .await?
        .remove(&media.id)
        .unwrap_or_default()
        .into_iter()
        .map(|(s, e)| ((s, e.number), e.id))
        .collect();
    let mut ids = Vec::with_capacity(episodes.len());
    for episode in episodes {
        ids.push(match episode {
            Some(key) => Some(match index.get(key) {
                Some(id) => *id,
                None => {
                    catalog::ensure_episode(txn, media.id, key.0, key.1)
                        .await?
                        .id
                }
            }),
            None => None,
        });
    }
    Ok(ids)
}
