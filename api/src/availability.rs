//! What the caller can play on the Beam servers they linked.
//!
//! It is its own operation so that no page waits for another server: titles
//! are shown first, and this is asked beside them.

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::streaming::Availability;
use stacks_core::streaming::availability::{Answers, Available, Offer};

use crate::app::App;
use crate::ids::TitleRef;
use crate::problem::Internal;
use crate::security::SignedIn;

/// What the caller can play elsewhere.
#[derive(Tag)]
#[tag(
    name = "availability",
    description = "Which titles the caller can play on the Beam servers they linked, with links to them."
)]
pub struct AvailabilityTag;

/// The titles to ask the caller's Beam servers about.
#[derive(Debug, Schema, Serialize, Deserialize)]
pub struct AvailabilityRequest {
    #[schema(min_items = 1, max_items = 100)]
    pub titles: Vec<TitleRef>,
    /// Also list the playable episodes of each show (default `false`).
    pub episodes: Option<bool>,
}

/// An episode the caller can play.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct PlayableEpisode {
    pub season: i32,
    pub episode: i32,
    /// Its page in the Beam web app.
    pub url: String,
}

/// A Beam server a title can be played on.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct PlayableOn {
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The title's page in the Beam web app. It is always under the address
    /// the administrator gave for the server.
    pub url: String,
    /// The episodes that can be played, numbered as the title's own; empty
    /// for a movie, or when they were not asked for.
    pub episodes: Vec<PlayableEpisode>,
}

/// A title the caller can play.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct AvailableTitle {
    #[serde(rename = "ref")]
    pub reference: TitleRef,
    /// The servers it can be played on, at least one.
    pub servers: Vec<PlayableOn>,
}

/// What the caller's Beam servers said.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct AvailabilityAnswer {
    /// The titles that can be played. The others are absent, whatever the
    /// reason.
    pub titles: Vec<AvailableTitle>,
    /// The administrator's names for the caller's Beam servers that did not
    /// answer, so what they have is not known.
    pub unanswered: Vec<String>,
}

impl PlayableOn {
    fn new((server, offer): (String, Offer)) -> Self {
        let episodes = offer.episodes.into_iter().map(|e| PlayableEpisode {
            season: e.season,
            episode: e.number,
            url: e.url,
        });
        Self {
            server,
            url: offer.url,
            episodes: episodes.collect(),
        }
    }
}

impl From<Available> for AvailableTitle {
    fn from(available: Available) -> Self {
        Self {
            reference: available.title.into(),
            servers: available.servers.into_iter().map(PlayableOn::new).collect(),
        }
    }
}

impl From<Answers> for AvailabilityAnswer {
    fn from(answers: Answers) -> Self {
        Self {
            titles: answers.titles.into_iter().map(Into::into).collect(),
            unanswered: answers.unanswered,
        }
    }
}

/// What asking what can be played can fail with. A Beam server that does not
/// answer is no failure.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum FindAvailabilityError {
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// Ask the caller's Beam servers which of some titles the caller can play.
///
/// Each server answers with what the caller's account there may see, and may
/// have been asked up to a minute ago. One that is slow or down is named in
/// `unanswered`, and holds up the others for a few seconds at most.
#[kynos::post("/availability", operation_id = "findAvailability")]
async fn find_availability(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Inject(availability): Inject<Arc<Availability>>,
    Json(request): Json<AvailabilityRequest>,
) -> Result<Json<AvailabilityAnswer>, FindAvailabilityError> {
    let titles: Vec<_> = request.titles.into_iter().map(|title| title.0).collect();
    let episodes = request.episodes.unwrap_or_default();
    let answers = availability
        .of_titles(&db, caller.id(), &titles, episodes)
        .await
        .map_err(Internal::from)?;
    Ok(Json(answers.into()))
}

pub(crate) fn group() -> Group<App> {
    Group::new("/")
        .tag::<AvailabilityTag>()
        .mount(kynos::routes![find_availability])
}
