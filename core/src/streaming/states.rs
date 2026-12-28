//! What a user has watched of the titles a linked server asks about.

use chrono::{DateTime, Utc};
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::Title;
use super::matching::{self, Match};
use crate::entity::beam_event;
use crate::library::{plays, repo};
use crate::media::catalog;

/// A movie or an episode in a user's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedState {
    /// 0 for one that was unwatched.
    pub plays: u32,
    /// `None` too when nobody said when.
    pub last_watched_at: Option<DateTime<Utc>>,
    /// When it was last watched or unwatched.
    pub changed_at: DateTime<Utc>,
}

/// The state of each of `titles`, in order. `None` for one the user's history
/// says nothing of, or that they deleted. Changes nothing.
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
    let episode_id = match title {
        Title::Movie { .. } => None,
        Title::Episode { season, number, .. } => {
            let (season, number) = at.unwrap_or((*season, *number));
            match catalog::find_episode(db, media.id, season, number).await? {
                Some(episode) => Some(episode.id),
                None => return Ok(None),
            }
        }
    };
    let entry = repo::find_entry(db, user_id, media.id).await?;
    let Some(entry) = entry.filter(|e| e.deleted_at.is_none()) else {
        return Ok(None);
    };
    let all = plays::plays_of_title(db, entry.id, episode_id).await?;
    let live: Vec<_> = all.iter().filter(|p| p.voided_at.is_none()).collect();
    if live.is_empty() {
        let unwatched = all.iter().filter_map(|p| p.voided_at).max();
        return Ok(unwatched.map(|at| WatchedState {
            plays: 0,
            last_watched_at: None,
            changed_at: at.to_utc(),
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
                None => p.created_at,
            }
        })
        .max();
    Ok(changed_at.map(|at| WatchedState {
        plays: u32::try_from(live.len()).unwrap_or(u32::MAX),
        last_watched_at: live
            .iter()
            .filter_map(|p| p.watched_at)
            .max()
            .map(|at| at.to_utc()),
        changed_at: at.to_utc(),
    }))
}
