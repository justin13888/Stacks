//! Library mutations. Each public method is one transaction that also writes
//! the `entry_events` row(s) describing what it changed; any failure rolls
//! back the change and its events together.

use std::collections::HashMap;

use sea_orm::{DatabaseConnection, DatabaseTransaction, DbErr, EntityTrait, TransactionTrait};
use uuid::Uuid;

use crate::entity::enums::{EntryEventKind, EntryStatus, PlaySource};
use crate::entity::{entry_progress, library_entry, media, play, tag, watch_run};
use crate::media::catalog;
use crate::pagination::Slice;

use super::events::{Described, EntryState};
use super::listing::{self, EntryPosition, LibraryFilter, LibrarySort};
use super::patch::{EntryPatch, RunDate, RunPatch};
use super::schedule::{self, CalendarEpisode, UpNext};
use super::{LibraryError, events, plays, repo};
use crate::streaming::outbox;
use logging::Stamp;
use writes::{apply_patch, ensure_entry, insert_run, restore_entry, set_status, today};

pub(crate) mod logging;
pub(in crate::library) mod writes;

/// An entry with its catalog snapshot and derived progress.
#[derive(Debug, Clone)]
pub struct EntryView {
    pub entry: library_entry::Model,
    pub media: media::Model,
    /// `None` only if the view row is missing, which the view's definition
    /// rules out for a stored entry.
    pub progress: Option<entry_progress::Model>,
    /// The highest-numbered run; `None` before the first play or run.
    pub current_run: Option<watch_run::Model>,
    /// The tags the entry carries, by name.
    pub tags: Vec<tag::Model>,
}

#[cfg(feature = "test-support")]
pub mod test_support;

/// The plays one request logs against a title, in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayBatch {
    /// One play of a movie.
    Movie,
    /// One play of each listed `(season, episode)`, in order.
    Episodes(Vec<(i32, i32)>),
    /// One play of each listed `(season, episode)` not already watched in
    /// the current run.
    Unwatched(Vec<(i32, i32)>),
}

/// An episode watched in a run, with when it was last watched and the live
/// plays that make it watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedEpisode {
    pub season: i32,
    pub episode: i32,
    pub watched_at: Option<sea_orm::prelude::DateTimeWithTimeZone>,
    /// The ids of its live plays in the run, oldest first. Voiding every one
    /// makes the episode unwatched.
    pub plays: Vec<Uuid>,
}

pub struct LibraryService {
    db: DatabaseConnection,
}

impl LibraryService {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    // ------------------------------------------------------------------ reads

    /// The user's live entry for a title.
    pub async fn get(
        &self,
        user_id: Uuid,
        media_id: Uuid,
    ) -> Result<Option<EntryView>, LibraryError> {
        let Some(entry) = repo::find_entry(&self.db, user_id, media_id)
            .await?
            .filter(|e| e.deleted_at.is_none())
        else {
            return Ok(None);
        };
        let media = media_row(&self.db, entry.media_id).await?;
        let progress = repo::progress(&self.db, entry.id).await?;
        let current_run = repo::current_run(&self.db, entry.id).await?;
        let tags = repo::tags_for_entries(&self.db, &[entry.id])
            .await?
            .remove(&entry.id)
            .unwrap_or_default();
        Ok(Some(EntryView {
            entry,
            media,
            progress,
            current_run,
            tags,
        }))
    }

    /// One window of the library (or of the trash), continuing after
    /// `after`, which must be a position of `sort`.
    pub async fn list(
        &self,
        user_id: Uuid,
        filter: &LibraryFilter,
        sort: LibrarySort,
        after: Option<&EntryPosition>,
        limit: u64,
    ) -> Result<Slice<EntryView>, LibraryError> {
        let rows = listing::list_entries(&self.db, user_id, filter, sort, after, limit).await?;
        let more = rows.more;
        let items = self.attach_progress(rows.items).await?;
        Ok(Slice { items, more })
    }

    /// Every live entry (for stats and export).
    pub async fn all(&self, user_id: Uuid) -> Result<Vec<EntryView>, LibraryError> {
        let rows = repo::all_entries(&self.db, user_id).await?;
        self.attach_progress(rows).await
    }

    /// Soft-deleted entries, most recently deleted first.
    pub async fn trash(&self, user_id: Uuid) -> Result<Vec<EntryView>, LibraryError> {
        let rows = repo::list_trash(&self.db, user_id).await?;
        self.attach_progress(rows).await
    }

    async fn attach_progress(
        &self,
        rows: Vec<(library_entry::Model, media::Model)>,
    ) -> Result<Vec<EntryView>, LibraryError> {
        let ids: Vec<Uuid> = rows.iter().map(|(e, _)| e.id).collect();
        let mut runs = repo::current_runs(&self.db, &ids).await?;
        let mut tags = repo::tags_for_entries(&self.db, &ids).await?;
        let mut progress: HashMap<Uuid, entry_progress::Model> = repo::progress_many(&self.db, ids)
            .await?
            .into_iter()
            .map(|p| (p.entry_id, p))
            .collect();
        Ok(rows
            .into_iter()
            .map(|(entry, media)| EntryView {
                progress: progress.remove(&entry.id),
                current_run: runs.remove(&entry.id),
                tags: tags.remove(&entry.id).unwrap_or_default(),
                entry,
                media,
            })
            .collect())
    }

    /// The runs of the user's entry for a title, first watch first.
    pub async fn runs(
        &self,
        user_id: Uuid,
        media_id: Uuid,
    ) -> Result<Vec<watch_run::Model>, LibraryError> {
        let entry = repo::find_entry(&self.db, user_id, media_id)
            .await?
            .ok_or(LibraryError::NotFound)?;
        Ok(repo::runs_for_entry(&self.db, entry.id).await?)
    }

    /// Every play of the user's entry for a title, voided ones included.
    pub async fn plays(
        &self,
        user_id: Uuid,
        media_id: Uuid,
    ) -> Result<Vec<play::Model>, LibraryError> {
        let entry = repo::find_entry(&self.db, user_id, media_id)
            .await?
            .ok_or(LibraryError::NotFound)?;
        Ok(plays::plays_for_entry(&self.db, entry.id).await?)
    }

    /// The latest live play of an episode in the current run, if any — what
    /// "is this episode watched?" means.
    pub async fn episode_play(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        season: i32,
        episode: i32,
    ) -> Result<Option<play::Model>, LibraryError> {
        let Some(entry) = repo::find_entry(&self.db, user_id, media_id).await? else {
            return Ok(None);
        };
        let Some(run) = repo::current_run(&self.db, entry.id).await? else {
            return Ok(None);
        };
        let Some(ep) = catalog::find_episode(&self.db, media_id, season, episode).await? else {
            return Ok(None);
        };
        Ok(plays::latest_active_episode_play(&self.db, run.id, ep.id).await?)
    }

    /// The user's entry for a title in any state, soft-deleted included.
    pub async fn entry(
        &self,
        user_id: Uuid,
        media_id: Uuid,
    ) -> Result<Option<library_entry::Model>, LibraryError> {
        Ok(repo::find_entry(&self.db, user_id, media_id).await?)
    }

    /// The episodes watched in an entry's current run, in order, each with
    /// when it was last watched.
    pub async fn watched_in_current_run(
        &self,
        entry_id: Uuid,
    ) -> Result<Vec<WatchedEpisode>, LibraryError> {
        let Some(run) = repo::current_run(&self.db, entry_id).await? else {
            return Ok(Vec::new());
        };
        let live = plays::live_plays_in_runs(&self.db, &[run.id]).await?;
        let ids: Vec<Uuid> = live.iter().filter_map(|p| p.episode_id).collect();
        let numbers = catalog::episode_numbers(&self.db, &ids).await?;
        let mut latest: std::collections::BTreeMap<(i32, i32), WatchedEpisode> =
            std::collections::BTreeMap::new();
        for p in live {
            let Some(&(season, episode)) = p.episode_id.and_then(|e| numbers.get(&e)) else {
                continue;
            };
            let slot = latest.entry((season, episode)).or_insert(WatchedEpisode {
                season,
                episode,
                watched_at: None,
                plays: Vec::new(),
            });
            if p.watched_at > slot.watched_at {
                slot.watched_at = p.watched_at;
            }
            // `live` is oldest first, so the ids are too.
            slot.plays.push(p.id);
        }
        Ok(latest.into_values().collect())
    }

    /// One window of the user's events, newest first, optionally for one
    /// entry, continuing after the event `after`.
    pub async fn history(
        &self,
        user_id: Uuid,
        entry_id: Option<Uuid>,
        after: Option<Uuid>,
        limit: u64,
    ) -> Result<Slice<Described>, LibraryError> {
        let window = events::list(&self.db, user_id, entry_id, after, limit).await?;
        let more = window.more;
        let items = events::describe(&self.db, window.items).await?;
        Ok(Slice { items, more })
    }

    /// The entries (any state) and snapshots the given entry ids name.
    pub async fn entries_by_ids(
        &self,
        entry_ids: &[Uuid],
    ) -> Result<Vec<(library_entry::Model, media::Model)>, LibraryError> {
        Ok(repo::entries_by_ids(&self.db, entry_ids).await?)
    }

    /// The next episode of each show in progress, and what else to resume.
    pub async fn up_next(&self, user_id: Uuid) -> Result<Vec<UpNext>, LibraryError> {
        Ok(schedule::up_next(&self.db, user_id).await?)
    }

    /// The episodes airing from `from` to `to` for the user's shows.
    pub async fn calendar(
        &self,
        user_id: Uuid,
        from: chrono::NaiveDate,
        to: chrono::NaiveDate,
    ) -> Result<Vec<CalendarEpisode>, LibraryError> {
        Ok(schedule::calendar(&self.db, user_id, from, to).await?)
    }

    // -------------------------------------------------------------- mutations

    /// Add a title to the library (or restore it from the trash) and apply
    /// `patch`. A new entry starts as `planning` unless the patch says
    /// otherwise.
    pub async fn upsert(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        patch: EntryPatch,
    ) -> Result<library_entry::Model, LibraryError> {
        patch.validate()?;
        let txn = self.db.begin().await?;
        let initial = patch.status.unwrap_or(EntryStatus::Planning);
        let (entry, _) = ensure_entry(&txn, user_id, media_id, initial, None).await?;
        let entry = apply_patch(&txn, user_id, entry, &patch, None).await?;
        txn.commit().await?;
        Ok(entry)
    }

    /// Set an entry to exactly `state`, adding the title (or restoring it from
    /// the trash) first if need be, and say whether it was not live before.
    /// With `only_if_absent`, a live entry is [`LibraryError::AlreadyLive`].
    pub async fn replace(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        state: EntryState,
        only_if_absent: bool,
    ) -> Result<(library_entry::Model, bool), LibraryError> {
        let patch = EntryPatch {
            status: Some(state.status),
            score: Some(state.score).into(),
            favourite: Some(state.favourite),
            notes: Some(state.notes).into(),
        };
        patch.validate()?;
        let txn = self.db.begin().await?;
        let (entry, made_live) = ensure_entry(&txn, user_id, media_id, state.status, None).await?;
        if only_if_absent && !made_live {
            return Err(LibraryError::AlreadyLive);
        }
        let entry = apply_patch(&txn, user_id, entry, &patch, None).await?;
        txn.commit().await?;
        Ok((entry, made_live))
    }

    /// Change an existing live entry. Absent fields are left untouched.
    pub async fn patch(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        patch: EntryPatch,
    ) -> Result<library_entry::Model, LibraryError> {
        self.patch_on(user_id, media_id, patch, None).await
    }

    /// [`patch`](Self::patch), with the run dates its status implies (a run
    /// `watching` opens, the completion `completed` stamps) taken from `on`
    /// rather than today. With `on`, they are written even if the status
    /// does not change, but a date already set is never overwritten.
    pub async fn patch_on(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        patch: EntryPatch,
        on: Option<RunDate>,
    ) -> Result<library_entry::Model, LibraryError> {
        patch.validate()?;
        let txn = self.db.begin().await?;
        let entry = repo::lock_entry(&txn, user_id, media_id)
            .await?
            .filter(|e| e.deleted_at.is_none())
            .ok_or(LibraryError::NotFound)?;
        let entry = apply_patch(&txn, user_id, entry, &patch, on).await?;
        txn.commit().await?;
        Ok(entry)
    }

    /// Move an entry to the trash. Its runs, plays, tags and history stay.
    pub async fn delete(&self, user_id: Uuid, media_id: Uuid) -> Result<(), LibraryError> {
        let txn = self.db.begin().await?;
        let entry = repo::lock_entry(&txn, user_id, media_id)
            .await?
            .filter(|e| e.deleted_at.is_none())
            .ok_or(LibraryError::NotFound)?;
        let after = repo::set_deleted(&txn, entry.id, true).await?;
        events::record(
            &txn,
            entry.id,
            user_id,
            EntryEventKind::EntryDeleted,
            Some(&entry),
            Some(&after),
        )
        .await?;
        txn.commit().await?;
        Ok(())
    }

    /// Bring a trashed entry back exactly as it was (a live one is `AlreadyLive`).
    pub async fn restore(
        &self,
        user_id: Uuid,
        media_id: Uuid,
    ) -> Result<library_entry::Model, LibraryError> {
        let txn = self.db.begin().await?;
        let entry = repo::lock_entry(&txn, user_id, media_id)
            .await?
            .ok_or(LibraryError::NotFound)?;
        if entry.deleted_at.is_none() {
            return Err(LibraryError::AlreadyLive);
        }
        let after = restore_entry(&txn, user_id, entry).await?;
        txn.commit().await?;
        Ok(after)
    }

    /// Start a rewatch: a new run, and the entry back to `watching`. A
    /// `started` before the previous run finished is
    /// [`LibraryError::RunDatesOutOfOrder`].
    pub async fn start_rewatch(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        started: Option<RunDate>,
    ) -> Result<watch_run::Model, LibraryError> {
        let txn = self.db.begin().await?;
        let entry = repo::lock_entry(&txn, user_id, media_id)
            .await?
            .filter(|e| e.deleted_at.is_none())
            .ok_or(LibraryError::NotFound)?;
        let previous = repo::current_run(&txn, entry.id).await?;
        if let (Some(start), Some(done)) = (started, previous.as_ref().and_then(RunDate::completed))
            && start.is_before(done)
        {
            return Err(LibraryError::RunDatesOutOfOrder);
        }
        let next = previous.map_or(1, |r| r.run_number + 1);
        let run = insert_run(
            &txn,
            user_id,
            entry.id,
            next,
            Some(started.unwrap_or_else(today)),
            None,
        )
        .await?;
        set_status(&txn, user_id, entry, EntryStatus::Watching, None).await?;
        txn.commit().await?;
        Ok(run)
    }

    /// Change a run's dates. Absent fields are left untouched; a change that
    /// would finish the run before it started is
    /// [`LibraryError::RunDatesOutOfOrder`].
    pub async fn update_run(
        &self,
        user_id: Uuid,
        run_id: Uuid,
        patch: RunPatch,
    ) -> Result<watch_run::Model, LibraryError> {
        let txn = self.db.begin().await?;
        let run = repo::find_run(&txn, run_id)
            .await?
            .ok_or(LibraryError::RunNotFound)?;
        owned_entry(&txn, user_id, run.entry_id)
            .await?
            .ok_or(LibraryError::RunNotFound)?;
        patch.check(&run)?;
        let Some(am) = patch.to_update(&run) else {
            return Ok(run);
        };
        let after = repo::update_run(&txn, am).await?;
        events::record(
            &txn,
            run.entry_id,
            user_id,
            EntryEventKind::RunUpdated,
            Some(&run),
            Some(&after),
        )
        .await?;
        txn.commit().await?;
        Ok(after)
    }

    /// Change the dates of run `number` of the user's live entry for a
    /// title. Absent fields are left untouched.
    pub async fn update_run_by_number(
        &self,
        user_id: Uuid,
        media_id: Uuid,
        number: i32,
        patch: RunPatch,
    ) -> Result<watch_run::Model, LibraryError> {
        let entry = repo::find_entry(&self.db, user_id, media_id)
            .await?
            .filter(|e| e.deleted_at.is_none())
            .ok_or(LibraryError::NotFound)?;
        let run = repo::run_by_number(&self.db, entry.id, number)
            .await?
            .ok_or(LibraryError::RunNotFound)?;
        self.update_run(user_id, run.id, patch).await
    }

    /// Record a batch of plays in one transaction, with one `play_logged`
    /// event each.
    ///
    /// Tracks the title if it is not in the library yet (restoring it from
    /// the trash if need be), opens run 1 if there is none, and moves a
    /// `planning` entry to `watching`. Finishing the title completes it.
    /// [`PlayBatch::Unwatched`] skips episodes already watched in the
    /// current run, and when that leaves nothing, nothing changes at all.
    pub async fn log_plays(
        &self,
        user_id: Uuid,
        media: &media::Model,
        batch: PlayBatch,
        watched_at: Option<sea_orm::prelude::DateTimeWithTimeZone>,
        source: PlaySource,
        import_id: Option<Uuid>,
    ) -> Result<Vec<play::Model>, LibraryError> {
        let stamp = Stamp {
            watched_at,
            on: None,
            source,
            import_id,
            received: None,
        };
        self.log_batch(user_id, media, batch, stamp).await
    }

    /// [`log_plays`](Self::log_plays) by hand, with the run dates the plays
    /// imply taken from `on` (the day they were watched, as precisely as
    /// known) rather than today: a run they open starts then, an open run
    /// they land in that started later (or never said) starts then, and the
    /// completion a movie play stamps is then. A finished run keeps its
    /// dates.
    pub async fn log_plays_on(
        &self,
        user_id: Uuid,
        media: &media::Model,
        batch: PlayBatch,
        watched_at: Option<sea_orm::prelude::DateTimeWithTimeZone>,
        on: Option<RunDate>,
        source: PlaySource,
    ) -> Result<Vec<play::Model>, LibraryError> {
        let stamp = Stamp {
            watched_at,
            on,
            source,
            import_id: None,
            received: None,
        };
        self.log_batch(user_id, media, batch, stamp).await
    }

    async fn log_batch(
        &self,
        user_id: Uuid,
        media: &media::Model,
        batch: PlayBatch,
        stamp: Stamp,
    ) -> Result<Vec<play::Model>, LibraryError> {
        let txn = self.db.begin().await?;
        let logged = logging::log(&txn, user_id, media, batch, stamp).await?;
        txn.commit().await?;
        Ok(logged)
    }

    /// Undo a play by voiding it. The play row is kept. A title left without
    /// a play is unwatched on the user's linked servers too.
    pub async fn void_play(
        &self,
        user_id: Uuid,
        play_id: Uuid,
    ) -> Result<play::Model, LibraryError> {
        let txn = self.db.begin().await?;
        let (play, entry) = owned_play(&txn, user_id, play_id).await?;
        if play.voided_at.is_some() {
            return Err(LibraryError::AlreadyVoided);
        }
        let at = crate::db::now();
        let after = logging::void(&txn, &entry, &play, at).await?;
        outbox::voided(&txn, &entry, play.episode_id, at, None).await?;
        txn.commit().await?;
        Ok(after)
    }

    /// Undo a void: the play counts again, exactly as it was logged (same
    /// id, run, episode, time and source). A title that had no other play is
    /// watched again on the user's linked servers too.
    pub async fn restore_play(
        &self,
        user_id: Uuid,
        play_id: Uuid,
    ) -> Result<play::Model, LibraryError> {
        let txn = self.db.begin().await?;
        let (play, entry) = owned_play(&txn, user_id, play_id).await?;
        if play.voided_at.is_none() {
            return Err(LibraryError::NotVoided);
        }
        outbox::restored(&txn, &entry, &play, crate::db::now()).await?;
        let after = plays::restore_play(&txn, play.id).await?;
        events::record(
            &txn,
            entry.id,
            user_id,
            EntryEventKind::PlayRestored,
            Some(&play),
            Some(&after),
        )
        .await?;
        txn.commit().await?;
        Ok(after)
    }
}

async fn media_row(db: &DatabaseConnection, media_id: Uuid) -> Result<media::Model, LibraryError> {
    media::Entity::find_by_id(media_id)
        .one(db)
        .await?
        .ok_or_else(|| LibraryError::Db(DbErr::RecordNotFound(media_id.to_string())))
}

/// A play of the user's and the entry it belongs to, both locked: the entry
/// first, as everything that logs plays does. Someone else's play is
/// [`LibraryError::PlayNotFound`], like a missing one.
async fn owned_play(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    play_id: Uuid,
) -> Result<(play::Model, library_entry::Model), LibraryError> {
    let entry = repo::lock_entry_of_play(txn, user_id, play_id)
        .await?
        .ok_or(LibraryError::PlayNotFound)?;
    let play = plays::lock_play(txn, play_id)
        .await?
        .ok_or(LibraryError::PlayNotFound)?;
    Ok((play, entry))
}

/// The entry with `entry_id` if it belongs to `user_id`.
async fn owned_entry(
    txn: &DatabaseTransaction,
    user_id: Uuid,
    entry_id: Uuid,
) -> Result<Option<library_entry::Model>, LibraryError> {
    Ok(library_entry::Entity::find_by_id(entry_id)
        .one(txn)
        .await?
        .filter(|e| e.user_id == user_id))
}
