//! Keeping watch history in step with the streaming servers users linked.
//!
//! A [`StreamingService`] is a server that plays titles, seen from one user's
//! link to it. [`beam`] is the only one there is
//! ([ADR 0015](../../../docs/adr/0015-stacks-beam-link-protocol.md)), and
//! nothing else here names `stacks-link`.
//!
//! - [`receive`] applies what a service sends, once each.
//! - [`outbox`] queues what changed here, in the transaction of the change,
//!   and [`sender`] delivers it.
//! - [`merge`] queues what was watched before the link was made.
//! - [`matching`] finds the title a service means, by exact id.
//! - [`states`] answers what the user has watched of some titles.
//!
//! The newest change to a title wins. A play is added whenever it arrives, and
//! an unwatching undoes the older plays of its own link only.

pub mod beam;
mod matching;
pub mod merge;
pub mod outbox;
pub mod receive;
pub mod sender;
pub mod states;

use chrono::{DateTime, NaiveDate, Utc};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use receive::{ReceiveError, Receiver};
pub use sender::Sender;
pub use states::{WatchedState, watched_states};

/// A user's link with a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceLink {
    pub id: Uuid,
    /// The administrator's name for the server.
    pub server: String,
}

/// The external ids of one movie or show.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleIds {
    pub tmdb: Option<i32>,
    pub anilist: Option<i32>,
    /// With its prefix: `tt0137523`.
    pub imdb: Option<String>,
    pub tvdb: Option<u64>,
}

/// What can be watched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Title {
    Movie {
        ids: TitleIds,
    },
    Episode {
        show: TitleIds,
        /// 0 holds the specials.
        season: i32,
        number: i32,
        /// Tells apart two numberings of a season.
        air_date: Option<NaiveDate>,
    },
}

/// A change to a user's watch history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchChange {
    /// Unique within a link.
    pub id: Uuid,
    /// When it was made.
    pub at: DateTime<Utc>,
    pub title: Title,
    pub change: Change,
}

/// What a [`WatchChange`] says of its title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Play {
        /// `None` when the user marked it without saying.
        watched_at: Option<DateTime<Utc>>,
        /// Marked watched, rather than played to the end.
        by_hand: bool,
        /// How many plays it stands for, in a first merge: it adds nothing to
        /// a title that is watched already.
        count: Option<i32>,
    },
    Unwatched,
}

/// Why a service did not do what it was asked. Safe to log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// This side is to end too.
    #[error("the link was ended")]
    Ended,
    /// Nothing is lost by asking again later. A suspended link is one: its
    /// server takes the same changes once the account is enabled again.
    #[error("{0}")]
    Later(String),
    /// It would refuse the same request again.
    #[error("{0}")]
    Refused(String),
}

/// What a [`StreamingService`] answers with.
pub type ServiceFuture<'a, T> = BoxFuture<'a, Result<T, ServiceError>>;

/// A server that plays titles, seen from one user's link to it.
///
/// The methods return boxed futures so the trait stays dyn-compatible.
pub trait StreamingService: Send + Sync {
    /// Deliver the user's changes, oldest first. Success covers all of them,
    /// and a failure none.
    fn deliver<'a>(
        &'a self,
        link: &'a ServiceLink,
        changes: &'a [WatchChange],
    ) -> ServiceFuture<'a, ()>;

    /// Tell the service that the link was ended.
    fn end<'a>(&'a self, link: &'a ServiceLink) -> ServiceFuture<'a, ()>;
}
