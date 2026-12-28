//! What to watch next, and what airs when: computed from the catalog's
//! stored seasons and episodes, the plays of each entry's current run and
//! where the user stopped.
//!
//! Both lists are per user and small (one item per show, or the episodes of
//! a few weeks), so each is computed whole in a fixed number of queries and
//! paged in memory by a keyset position, never by an offset.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;
use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::enums::{EntryStatus, MediaKind};
use crate::entity::{blocklist, episode, library_entry, media, resume_position, season};
use crate::media::catalog;

use super::{plays, positions, repo};

/// The next episode of a show, or a movie the user stopped in the middle of.
#[derive(Debug, Clone, PartialEq)]
pub struct UpNext {
    pub media: media::Model,
    /// The season and number of the episode, and `None` for a movie.
    pub numbers: Option<(i32, i32)>,
    /// The stored episode, or `None` when only the season's episode count
    /// says it exists (its details have not been fetched yet).
    pub episode: Option<episode::Model>,
    /// Where the user stopped in it.
    pub position: Option<resume_position::Model>,
    /// When the user last watched the movie, or anything of the show.
    pub last_watched_at: Option<DateTimeWithTimeZone>,
}

/// Where an up-next item sits: the most recently watched or stopped first,
/// never-watched last, then by title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpNextPosition {
    pub active_at: Option<DateTimeWithTimeZone>,
    pub media_id: Uuid,
}

impl Ord for UpNextPosition {
    fn cmp(&self, other: &Self) -> Ordering {
        let active = match (&self.active_at, &other.active_at) {
            (Some(a), Some(b)) => b.cmp(a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        active.then_with(|| other.media_id.cmp(&self.media_id))
    }
}

impl PartialOrd for UpNextPosition {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl UpNext {
    pub fn position(&self) -> UpNextPosition {
        let stopped = self.position.as_ref().map(|p| p.changed_at);
        UpNextPosition {
            active_at: self.last_watched_at.max(stopped),
            media_id: self.media.id,
        }
    }
}

/// The episodes a show is known to have, outside specials, in order: the
/// stored ones, and those its stored season summaries count but no episode
/// row describes yet.
fn known_episodes(
    seasons: &[season::Model],
    episodes: &[(i32, episode::Model)],
) -> BTreeMap<(i32, i32), Option<episode::Model>> {
    let mut known: BTreeMap<(i32, i32), Option<episode::Model>> = BTreeMap::new();
    for s in seasons.iter().filter(|s| s.number >= 1) {
        for n in 1..=s.episode_count.unwrap_or(0) {
            known.insert((s.number, n), None);
        }
    }
    for (s, e) in episodes.iter().filter(|(s, _)| *s >= 1) {
        known.insert((*s, e.number), Some(e.clone()));
    }
    known
}

/// What to go on with, ordered by [`UpNextPosition`], each title once.
///
/// A show the user is watching has the episode they stopped in the middle of,
/// if they watched nothing of it since, and otherwise the one after the
/// furthest watched in the current run (the first episode when none is). With
/// nothing left it is not listed. Any other title is listed while the user can
/// resume it, unless they put it aside: paused, dropped, deleted or blocked.
pub async fn up_next<C: ConnectionTrait>(db: &C, user_id: Uuid) -> Result<Vec<UpNext>, DbErr> {
    // Newest first, so the first of a title is the one to go on with.
    let stopped = positions::live(db, user_id).await?;
    let mut out = next_of_shows(db, user_id, &stopped).await?;
    out.extend(resumable(db, user_id, &stopped).await?);
    out.sort_by_key(UpNext::position);
    Ok(out)
}

/// The shows the user is watching.
async fn next_of_shows<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    stopped: &[resume_position::Model],
) -> Result<Vec<UpNext>, DbErr> {
    let entries = repo::watching_shows(db, user_id).await?;
    let entry_ids: Vec<Uuid> = entries.iter().map(|(e, _)| e.id).collect();
    let media_ids: Vec<Uuid> = entries.iter().map(|(_, m)| m.id).collect();
    let progress: HashMap<Uuid, Option<DateTimeWithTimeZone>> =
        repo::progress_many(db, entry_ids.clone())
            .await?
            .into_iter()
            .map(|p| (p.entry_id, p.last_watched_at))
            .collect();
    let runs = repo::current_runs(db, &entry_ids).await?;
    let run_ids: Vec<Uuid> = runs.values().map(|r| r.id).collect();
    let mut watched: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for p in plays::live_plays_in_runs(db, &run_ids).await? {
        if let Some(episode) = p.episode_id {
            watched.entry(p.run_id).or_default().insert(episode);
        }
    }
    let seasons = catalog::seasons_of_many(db, &media_ids).await?;
    let episodes = catalog::episodes_of_many(db, &media_ids).await?;

    let mut out = Vec::new();
    for (entry, media) in entries {
        let known = known_episodes(
            seasons.get(&media.id).map_or(&[][..], Vec::as_slice),
            episodes.get(&media.id).map_or(&[][..], Vec::as_slice),
        );
        let seen = runs
            .get(&entry.id)
            .and_then(|r| watched.get(&r.id))
            .cloned()
            .unwrap_or_default();
        let furthest = episodes
            .get(&media.id)
            .into_iter()
            .flatten()
            .filter(|(_, e)| seen.contains(&e.id))
            .map(|(s, e)| (*s, e.number))
            .max();
        let last_watched_at = progress.get(&entry.id).copied().flatten();
        let latest = stopped.iter().find(|p| p.media_id == media.id);
        let resumed = latest.filter(|p| since(p, last_watched_at)).and_then(|p| {
            let of_show = episodes.get(&media.id)?;
            let (season, e) = of_show.iter().find(|(_, e)| Some(e.id) == p.episode_id)?;
            Some(((*season, e.number), Some(e.clone())))
        });
        let next = resumed.or_else(|| {
            known
                .into_iter()
                .find(|(position, _)| furthest.is_none_or(|f| *position > f))
        });
        let Some((numbers, episode)) = next else {
            continue;
        };
        let position = episode.as_ref().and_then(|e| {
            let mut stopped = stopped.iter();
            stopped.find(|p| p.episode_id == Some(e.id)).cloned()
        });
        out.push(UpNext {
            last_watched_at,
            media,
            numbers: Some(numbers),
            episode,
            position,
        });
    }
    Ok(out)
}

/// Whether the user stopped there after they last watched anything of the title.
fn since(position: &resume_position::Model, watched: Option<DateTimeWithTimeZone>) -> bool {
    watched.is_none_or(|at| position.changed_at > at)
}

/// The titles the user can resume that are not shows they are watching.
async fn resumable<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    stopped: &[resume_position::Model],
) -> Result<Vec<UpNext>, DbErr> {
    if stopped.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = stopped.iter().map(|p| p.media_id).collect();
    let mut titles: HashMap<Uuid, media::Model> = media::Entity::find()
        .filter(media::Column::Id.is_in(ids.clone()))
        .all(db)
        .await?
        .into_iter()
        .map(|m| (m.id, m))
        .collect();
    let blocked = blocklist::Entity::find()
        .filter(blocklist::Column::UserId.eq(user_id))
        .filter(blocklist::Column::MediaId.is_in(ids.clone()))
        .all(db)
        .await?;
    for row in blocked {
        titles.remove(&row.media_id);
    }
    let entries = library_entry::Entity::find()
        .filter(library_entry::Column::UserId.eq(user_id))
        .filter(library_entry::Column::MediaId.is_in(ids))
        .all(db)
        .await?;
    let mut watched: HashMap<Uuid, Option<DateTimeWithTimeZone>> =
        repo::progress_many(db, entries.iter().map(|e| e.id).collect())
            .await?
            .into_iter()
            .map(|p| (p.entry_id, p.last_watched_at))
            .collect();
    let mut last_watched = HashMap::new();
    for entry in entries {
        let aside = matches!(entry.status, EntryStatus::Paused | EntryStatus::Dropped);
        let show = titles.get(&entry.media_id).map(|m| m.kind) == Some(MediaKind::Show);
        let listed = show && entry.status == EntryStatus::Watching;
        if aside || listed || entry.deleted_at.is_some() {
            titles.remove(&entry.media_id);
        }
        last_watched.insert(entry.media_id, watched.remove(&entry.id).flatten());
    }

    let episode_ids: Vec<Uuid> = stopped.iter().filter_map(|p| p.episode_id).collect();
    let numbers = catalog::episode_numbers(db, &episode_ids).await?;
    let mut episodes: HashMap<Uuid, episode::Model> = episode::Entity::find()
        .filter(episode::Column::Id.is_in(episode_ids))
        .all(db)
        .await?
        .into_iter()
        .map(|e| (e.id, e))
        .collect();
    let mut out = Vec::new();
    for position in stopped {
        let last_watched_at = last_watched.get(&position.media_id).copied().flatten();
        // Only the first of a title finds it here.
        let Some(media) = titles.remove(&position.media_id) else {
            continue;
        };
        if since(position, last_watched_at) {
            out.push(UpNext {
                media,
                numbers: position.episode_id.and_then(|e| numbers.get(&e).copied()),
                episode: position.episode_id.and_then(|e| episodes.remove(&e)),
                position: Some(position.clone()),
                last_watched_at,
            });
        }
    }
    Ok(out)
}

/// One episode airing for a show in the user's library.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEpisode {
    pub entry: library_entry::Model,
    pub media: media::Model,
    pub season: i32,
    pub episode: episode::Model,
    pub air_date: NaiveDate,
    /// Whether the user has watched it in the entry's current run.
    pub watched: bool,
}

/// Where a calendar episode sits: by air date, then title (ignoring case),
/// then title row, season and episode.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CalendarPosition(pub NaiveDate, pub String, pub Uuid, pub i32, pub i32);

impl CalendarEpisode {
    pub fn position(&self) -> CalendarPosition {
        CalendarPosition(
            self.air_date,
            self.media.title.to_lowercase(),
            self.media.id,
            self.season,
            self.episode.number,
        )
    }
}

/// The stored episodes airing from `from` to `to` (inclusive) of every show
/// in the user's live library that they have not dropped, ordered by
/// [`CalendarPosition`].
pub async fn calendar<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<CalendarEpisode>, DbErr> {
    let entries = library_entry::Entity::find()
        .filter(library_entry::Column::UserId.eq(user_id))
        .filter(library_entry::Column::DeletedAt.is_null())
        .filter(library_entry::Column::Status.ne(EntryStatus::Dropped))
        .all(db)
        .await?;
    let entries = repo::with_media(db, entries).await?;
    let by_media: HashMap<Uuid, (library_entry::Model, media::Model)> =
        entries.into_iter().map(|(e, m)| (m.id, (e, m))).collect();
    if by_media.is_empty() {
        return Ok(Vec::new());
    }
    let airing = episode::Entity::find()
        .filter(episode::Column::MediaId.is_in(by_media.keys().copied()))
        .filter(episode::Column::AirDate.between(from, to))
        .all(db)
        .await?;
    if airing.is_empty() {
        return Ok(Vec::new());
    }
    let season_numbers: HashMap<Uuid, i32> = season::Entity::find()
        .filter(season::Column::Id.is_in(airing.iter().map(|e| e.season_id)))
        .all(db)
        .await?
        .into_iter()
        .map(|s| (s.id, s.number))
        .collect();
    let entry_ids: Vec<Uuid> = by_media.values().map(|(e, _)| e.id).collect();
    let runs = repo::current_runs(db, &entry_ids).await?;
    let run_ids: Vec<Uuid> = runs.values().map(|r| r.id).collect();
    let watched: HashSet<(Uuid, Uuid)> = plays::live_plays_in_runs(db, &run_ids)
        .await?
        .into_iter()
        .filter_map(|p| Some((p.run_id, p.episode_id?)))
        .collect();

    let mut out: Vec<CalendarEpisode> = airing
        .into_iter()
        .filter_map(|episode| {
            let (entry, media) = by_media.get(&episode.media_id)?;
            let season = *season_numbers.get(&episode.season_id)?;
            let air_date = episode.air_date?;
            let watched = runs
                .get(&entry.id)
                .is_some_and(|r| watched.contains(&(r.id, episode.id)));
            Some(CalendarEpisode {
                entry: entry.clone(),
                media: media.clone(),
                season,
                air_date,
                watched,
                episode,
            })
        })
        .collect();
    out.sort_by_key(CalendarEpisode::position);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Option<DateTimeWithTimeZone> {
        chrono::DateTime::from_timestamp(secs, 0).map(Into::into)
    }

    #[test]
    fn up_next_orders_recent_first_and_unwatched_last() {
        let ids: Vec<Uuid> = (0..3).map(|_| Uuid::now_v7()).collect();
        let mut positions = [
            UpNextPosition {
                active_at: None,
                media_id: ids[0],
            },
            UpNextPosition {
                active_at: at(10),
                media_id: ids[1],
            },
            UpNextPosition {
                active_at: at(20),
                media_id: ids[2],
            },
        ];
        positions.sort();
        let order: Vec<Uuid> = positions.iter().map(|p| p.media_id).collect();
        assert_eq!(order, vec![ids[2], ids[1], ids[0]]);
    }
}
