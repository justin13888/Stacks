use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use super::{LinkPosition, LinkTitle};

/// Which of these titles may the linked user play?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct AvailabilityQuery {
    pub link: Uuid,
    #[cfg_attr(feature = "schema", schema(min_items = 1, max_items = 100))]
    pub titles: Vec<LinkTitle>,
    /// Also list the playable episodes of each show.
    #[serde(default)]
    pub episodes: bool,
}

/// The titles the user may play. One that is missing from Beam and one the
/// user may not see are both simply absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct AvailableTitles {
    pub titles: Vec<AvailableTitle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct AvailableTitle {
    /// Which title of the query this answers, counted from 0.
    pub index: u32,
    /// Its page in the Beam web app. Not to be used unless it is under the
    /// address configured for that peer.
    pub url: String,
    /// For a show, when the query asked.
    #[serde(default)]
    pub episodes: Vec<AvailableEpisode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct AvailableEpisode {
    pub season: u32,
    pub number: u32,
    /// As [`AvailableTitle::url`].
    pub url: String,
}

/// What does the linked user's watch data say about these movies and
/// episodes? A show has no state of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct WatchStateQuery {
    pub link: Uuid,
    #[cfg_attr(feature = "schema", schema(min_items = 1, max_items = 100))]
    pub titles: Vec<LinkTitle>,
}

/// The titles Stacks knows something about. The others are absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct WatchStates {
    pub states: Vec<WatchState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct WatchState {
    /// Which title of the query this answers, counted from 0.
    pub index: u32,
    /// How many plays count; 0 for a title that is not watched.
    pub plays: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_watched_at: Option<Timestamp>,
    /// When it was last watched or unwatched, to compare with the caller's
    /// own change. Absent when only the position is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<LinkPosition>,
    /// When the position was last set or cleared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_changed_at: Option<Timestamp>,
}

/// One of the two lists Stacks shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema, kynos::ParamValue))]
#[serde(rename_all = "snake_case")]
pub enum LinkListKind {
    Planned,
    Favourites,
}

/// The query parameters of the list operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema, kynos::QueryParams))]
pub struct LinkListQuery {
    pub link: Uuid,
    pub list: LinkListKind,
    /// The `next_cursor` of the previous page. Omit for the first page.
    pub cursor: Option<String>,
    /// At most this many items (default 50).
    #[cfg_attr(feature = "schema", schema(minimum = 1, maximum = 200))]
    pub limit: Option<u32>,
}

/// One page of a list, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkListPage {
    pub items: Vec<LinkListItem>,
    /// Pass as `cursor` to fetch the next page; absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// A title on a list, with nothing else about the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct LinkListItem {
    /// A movie or a show.
    pub title: LinkTitle,
    /// Shown to the user, as text.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    /// Its page in the Stacks web app. Not to be used unless it is under the
    /// address configured for Stacks.
    pub url: String,
}

impl LinkListQuery {
    /// Write these parameters to a URL's query.
    pub(crate) fn append_to(&self, url: &mut Url) {
        let mut query = url.query_pairs_mut();
        query.append_pair("link", &self.link.to_string());
        query.append_pair("list", self.list.as_str());
        if let Some(cursor) = &self.cursor {
            query.append_pair("cursor", cursor);
        }
        if let Some(limit) = self.limit {
            query.append_pair("limit", &limit.to_string());
        }
    }
}

impl LinkListKind {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Favourites => "favourites",
        }
    }
}
