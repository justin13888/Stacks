//! What a user has watched of the titles a linked server asks about.

use chrono::{DateTime, Utc};
use sea_orm::prelude::DateTimeWithTimeZone;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    QueryTrait,
};
use uuid::Uuid;

use super::Title;
use super::matching::{self, Match};
use crate::entity::enums::{PlaySource, WatchChangeKind};
use crate::entity::{beam_event, beam_link, resume_position};
use crate::library::{ResumePoint, plays, positions, repo};
use crate::media::catalog;

/// What is known of a movie or an episode for a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedState {
    /// 0 for one that was unwatched, or never watched.
    pub plays: u32,
    /// `None` too when nobody said when.
    pub last_watched_at: Option<DateTime<Utc>>,
    /// When it was last watched or unwatched. `None` when only its position is
    /// known.
    pub changed_at: Option<DateTime<Utc>>,
    /// Where to resume.
    pub position: Option<ResumePoint>,
    /// When that last changed, which clearing it does too.
    pub position_changed_at: Option<DateTime<Utc>>,
}

/// What the plays of a title say.
struct Watched {
    plays: u32,
    last_watched_at: Option<DateTimeWithTimeZone>,
    changed_at: DateTimeWithTimeZone,
}

/// The state of each of `titles`, in order. `None` for one that nothing is
/// known of: neither where to resume it nor, unless the user deleted it, its
/// history. Changes nothing.
pub async fn watched_states<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    titles: &[Title],
) -> Result<Vec<Option<WatchedState>>, DbErr> {
    let mut states = Vec::with_capacity(titles.len());
    for title in titles {
        states.push(state(db, user_id, title).await?);
    }
    Ok(states)
}

async fn state<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    title: &Title,
) -> Result<Option<WatchedState>, DbErr> {
    let Match::Title(media, at) = matching::find(db, user_id, title).await? else {
        return Ok(None);
    };
    // `None` for an episode the catalog has yet to hold.
    let place = match title {
        Title::Movie { .. } => Some((media.id, None)),
        Title::Episode { season, number, .. } => {
            let (season, number) = at.unwrap_or((*season, *number));
            let episode = catalog::find_episode(db, media.id, season, number).await?;
            episode.map(|e| (media.id, Some(e.id)))
        }
    };
    let entry = repo::find_entry(db, user_id, media.id).await?;
    let watched = match entry.filter(|e| e.deleted_at.is_none()).zip(place) {
        Some((entry, (_, episode_id))) => watched(db, entry.id, episode_id).await?,
        None => None,
    };
    // It may have been stored before this row of the title was in the library.
    let mut position: Option<resume_position::Model> = None;
    let others = matching::others(db, title, media.id).await?;
    for (media_id, episode_id) in place.into_iter().chain(others) {
        let there = positions::find(db, user_id, media_id, episode_id).await?;
        let ended = |p: &resume_position::Model| {
            let mut watched = watched.iter();
            p.position_ms.is_some() && watched.any(|w| w.changed_at >= p.changed_at)
        };
        if let Some(there) = there.filter(|p| !ended(p))
            && position
                .as_ref()
                .is_none_or(|p| p.changed_at < there.changed_at)
        {
            position = Some(there);
        }
    }
    if watched.is_none() && position.is_none() {
        return Ok(None);
    }
    Ok(Some(WatchedState {
        plays: watched.as_ref().map_or(0, |w| w.plays),
        last_watched_at: watched
            .as_ref()
            .and_then(|w| w.last_watched_at)
            .map(|at| at.to_utc()),
        changed_at: watched.map(|w| w.changed_at.to_utc()),
        position: position.as_ref().and_then(|p| p.point()),
        position_changed_at: position.map(|p| p.changed_at.to_utc()),
    }))
}

/// When the user last watched or unwatched a title, in the library or not, as
/// far as a play or a linked server says.
pub(crate) async fn last_change<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    media_id: Uuid,
    episode_id: Option<Uuid>,
) -> Result<Option<DateTimeWithTimeZone>, DbErr> {
    let logged = match repo::find_entry(db, user_id, media_id).await? {
        Some(entry) => watched(db, entry.id, episode_id).await?,
        None => None,
    };
    let links = beam_link::Entity::find()
        .select_only()
        .column(beam_link::Column::Id)
        .filter(beam_link::Column::UserId.eq(user_id))
        .into_query();
    // One that added no play, as the library had it already, is one too.
    let event = beam_event::Entity::find()
        .filter(beam_event::Column::LinkId.in_subquery(links))
        .filter(beam_event::Column::MediaId.eq(media_id))
        .filter(match episode_id {
            Some(id) => beam_event::Column::EpisodeId.eq(id),
            None => beam_event::Column::EpisodeId.is_null(),
        })
        .filter(beam_event::Column::Kind.ne(WatchChangeKind::Progress))
        .order_by_desc(beam_event::Column::At)
        .one(db)
        .await?;
    Ok(logged.map(|w| w.changed_at).max(event.map(|e| e.at)))
}

async fn watched<C: ConnectionTrait>(
    db: &C,
    entry_id: Uuid,
    episode_id: Option<Uuid>,
) -> Result<Option<Watched>, DbErr> {
    let all = plays::plays_of_title(db, entry_id, episode_id).await?;
    let live: Vec<_> = all.iter().filter(|p| p.voided_at.is_none()).collect();
    if live.is_empty() {
        let unwatched = all.iter().filter_map(|p| p.voided_at).max();
        return Ok(unwatched.map(|changed_at| Watched {
            plays: 0,
            last_watched_at: None,
            changed_at,
        }));
    }
    let events: Vec<Uuid> = live.iter().filter_map(|p| p.beam_event_id).collect();
    let events = beam_event::Entity::find()
        .filter(beam_event::Column::Id.is_in(events))
        .all(db)
        .await?;
    let changed_at = live
        .iter()
        .map(|p| {
            let event = events.iter().find(|e| Some(e.id) == p.beam_event_id);
            match event {
                // Restored since, which is a change of its own.
                _ if p.updated_at > p.created_at => p.updated_at,
                Some(event) => event.at,
                // One a backup brought was logged here when it arrived.
                None if p.source == PlaySource::Beam => p.watched_at.unwrap_or(p.created_at),
                None => p.created_at,
            }
        })
        .max();
    Ok(changed_at.map(|changed_at| Watched {
        plays: u32::try_from(live.len()).unwrap_or(u32::MAX),
        last_watched_at: live.iter().filter_map(|p| p.watched_at).max(),
        changed_at,
    }))
}
