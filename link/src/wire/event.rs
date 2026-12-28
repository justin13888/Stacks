use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::LinkTitle;

/// Changes to a linked user's watch data, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkEventBatch {
    pub link: Uuid,
    #[cfg_attr(feature = "schema", schema(min_items = 1, max_items = 100))]
    pub events: Vec<LinkEvent>,
}

/// One change. Exactly one of `play`, `unwatched` and `progress` is present;
/// an event with none is of a kind this version does not know, and is
/// acknowledged and ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkEvent {
    /// Unique within the link: a second event with this id adds nothing.
    pub id: Uuid,
    /// When the change happened. The most recent change to a title wins.
    pub at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play: Option<LinkPlay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwatched: Option<LinkUnwatched>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<LinkProgress>,
}

/// What an event says happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkChange {
    Play(LinkPlay),
    Unwatched(LinkUnwatched),
    Progress(LinkProgress),
}

impl LinkEvent {
    pub fn new(id: Uuid, at: Timestamp, change: LinkChange) -> Self {
        let mut event = Self {
            id,
            at,
            play: None,
            unwatched: None,
            progress: None,
        };
        match change {
            LinkChange::Play(play) => event.play = Some(play),
            LinkChange::Unwatched(unwatched) => event.unwatched = Some(unwatched),
            LinkChange::Progress(progress) => event.progress = Some(progress),
        }
        event
    }

    /// The change, or `None` for an event to acknowledge and ignore: one of
    /// an unknown kind, or one that claims to be several.
    pub fn into_change(self) -> Option<LinkChange> {
        match (self.play, self.unwatched, self.progress) {
            (Some(play), None, None) => Some(LinkChange::Play(play)),
            (None, Some(unwatched), None) => Some(LinkChange::Unwatched(unwatched)),
            (None, None, Some(progress)) => Some(LinkChange::Progress(progress)),
            _ => None,
        }
    }

    /// When the change counts as having happened, for an event that arrived
    /// at `arrival`: a time in the future counts as the time of arrival.
    pub fn effective_at(&self, arrival: Timestamp) -> Timestamp {
        self.at.min(arrival)
    }
}

/// A movie or an episode was watched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkPlay {
    pub title: LinkTitle,
    /// When it was watched; absent when the user marked it without saying.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watched_at: Option<Timestamp>,
    /// Marked watched by hand, rather than played to the end.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
    /// How many plays this stands for, when a first merge sends a total.
    /// Absent for a single play.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

/// A movie or an episode is no longer watched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkUnwatched {
    pub title: LinkTitle,
}

/// The resume position of a movie or an episode changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkProgress {
    pub title: LinkTitle,
    /// Absent when the user cleared it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<LinkPosition>,
}

/// Where to resume, in the file it was measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkPosition {
    pub position_ms: u64,
    /// The length of that file. Another cut of the title has another length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}
