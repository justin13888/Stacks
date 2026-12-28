//! Where the caller can resume, as linked Beam servers say. Stacks plays
//! nothing, so a position can only be cleared here.

use jiff::Timestamp;
use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::entity::resume_position;
use stacks_core::library::{LibraryError, positions};
use stacks_core::media::catalog;
use uuid::Uuid;

use super::entries::stored_title;
use super::feeds::FeedError;
use super::{EntryPath, unexpected, window};
use crate::page::{Page, PageParams};
use crate::problem::Internal;
use crate::security::SignedIn;

/// Where the caller stopped in a movie or an episode.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ResumePosition {
    pub id: Uuid,
    /// `null` for a movie.
    pub season: Option<u32>,
    /// `null` for a movie.
    pub episode: Option<u32>,
    /// Milliseconds from the start.
    pub position_ms: u64,
    /// The length of the file they stopped in, where it is known.
    pub duration_ms: Option<u64>,
    /// When they stopped there.
    pub changed_at: Timestamp,
}

impl ResumePosition {
    /// `None` when the position was cleared.
    pub(super) fn new(
        position: &resume_position::Model,
        numbers: Option<(i32, i32)>,
    ) -> Option<Self> {
        let point = position.point()?;
        Some(Self {
            id: position.id,
            season: numbers.and_then(|(season, _)| u32::try_from(season).ok()),
            episode: numbers.and_then(|(_, episode)| u32::try_from(episode).ok()),
            position_ms: u64::try_from(point.position_ms).ok()?,
            duration_ms: point.duration_ms.and_then(|ms| u64::try_from(ms).ok()),
            changed_at: crate::temporal::timestamp(position.changed_at),
        })
    }
}

/// The caller has no resume position with that id, or it was cleared.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("you have no resume position with that id")]
#[problem(base = crate::problem::BASE, status = 404, title = "Resume position not found")]
pub struct ResumePositionNotFound;

/// What clearing a resume position can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ClearPositionError {
    #[error(transparent)]
    #[problem(transparent)]
    NotFound(#[from] ResumePositionNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What `/resume-positions/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ResumePositionPath {
    /// The position's id.
    pub id: Uuid,
}

/// List where the caller can resume a title.
///
/// The movie, or each episode of the show they stopped in the middle of on a
/// linked Beam server, in episode order. The title need not be in the library.
#[kynos::get("/titles/{ref}/resume-positions", operation_id = "listResumePositions")]
pub(super) async fn list_resume_positions(
    Auth(caller): SignedIn,
    Path(path): Path<EntryPath>,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<ResumePosition>>, FeedError> {
    let stopped = match stored_title(&db, &path.reference).await? {
        Some(title) => positions::of_title(&db, caller.id(), title.id)
            .await
            .map_err(Internal::log)?,
        None => Vec::new(),
    };
    let episodes: Vec<Uuid> = stopped.iter().filter_map(|p| p.episode_id).collect();
    let numbers = catalog::episode_numbers(&db, &episodes)
        .await
        .map_err(Internal::log)?;
    let mut items: Vec<ResumePosition> = stopped
        .iter()
        .filter_map(|p| {
            let numbers = p.episode_id.and_then(|e| numbers.get(&e).copied());
            ResumePosition::new(p, numbers)
        })
        .collect();
    let key = |p: &ResumePosition| (p.season, p.episode);
    items.sort_by_key(key);
    Ok(Json(window(items, key, &params)?))
}

/// Clear a resume position.
///
/// The caller's linked Beam servers clear theirs too.
#[kynos::delete("/resume-positions/{id}", operation_id = "clearResumePosition")]
pub(super) async fn clear_resume_position(
    Auth(caller): SignedIn,
    Path(path): Path<ResumePositionPath>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<NoContent, ClearPositionError> {
    match positions::clear(&db, caller.id(), path.id).await {
        Ok(()) => Ok(NoContent),
        Err(LibraryError::PositionNotFound) => Err(ResumePositionNotFound.into()),
        Err(e) => Err(unexpected(e).into()),
    }
}
