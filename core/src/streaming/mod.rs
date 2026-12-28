//! Keeping watch history, and where to resume, in step with the streaming
//! servers users linked.
//!
//! A [`StreamingService`] is a server that plays titles, seen from one user's
//! link to it. [`beam`] is the only one there is
//! ([ADR 0015](../../../docs/adr/0015-stacks-beam-link-protocol.md)), and
//! nothing else here names `stacks-link`.
//!
//! - [`receive`] applies what a service sends, once each.
//! - [`outbox`] queues what changed here, in the transaction of the change,
//!   and [`sender`] delivers it.
//! - [`merge`] queues what was watched, and where to resume, before the link
//!   was made.
//! - [`matching`] finds the title a service means, by exact id.
//! - [`held`] is what matched nothing exactly, and `choices` what its user
//!   said it is.
//! - [`numbering`] turns the episodes of an AniList entry into the ones of a
//!   TMDB season, which the services number by.
//! - [`states`] answers what the user has watched of some titles.
//! - [`availability`] asks the services which titles the user can play.
//! - [`lists`] is the planned titles and favourites that a service may show.
//!
//! The newest change to a title wins. A play is added whenever it arrives, and
//! an unwatching undoes the older plays of its own link only. Either clears an
//! older resume position ([`positions`](crate::library::positions)).

pub mod availability;
pub mod beam;
mod choices;
pub mod held;
pub mod lists;
mod matching;
pub mod merge;
mod numbering;
pub mod outbox;
mod progress;
pub mod receive;
pub mod sender;
pub mod states;

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use futures::future::BoxFuture;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use availability::{Availability, Playable, Wanted};
pub use held::{ChoiceError, Unmatched, unmatched};
pub use receive::{ReceiveError, Receiver};
pub use sender::Sender;
pub use states::{WatchedState, watched_states};

use crate::entity::enums::{MediaKind, RefProvider, WatchChangeKind};
use crate::entity::media_ref;
use crate::library::ResumePoint;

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

impl TitleIds {
    /// The ids there are, as `media_refs` has them.
    pub(crate) fn refs(&self) -> Vec<(RefProvider, String)> {
        let refs = [
            (RefProvider::Tmdb, self.tmdb.map(|id| id.to_string())),
            (RefProvider::Anilist, self.anilist.map(|id| id.to_string())),
            (RefProvider::Imdb, self.imdb.clone()),
            (RefProvider::Tvdb, self.tvdb.map(|id| id.to_string())),
        ];
        refs.into_iter()
            .filter_map(|(provider, id)| Some((provider, id?)))
            .collect()
    }
}

/// Every id the catalog has for each title, by its row.
async fn title_ids<C: ConnectionTrait>(
    db: &C,
    titles: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, TitleIds>, DbErr> {
    let refs = media_ref::Entity::find()
        .filter(media_ref::Column::MediaId.is_in(titles))
        .all(db)
        .await?;
    let mut titles: HashMap<Uuid, TitleIds> = HashMap::new();
    for r in refs {
        let ids = titles.entry(r.media_id).or_default();
        match r.provider {
            RefProvider::Tmdb => ids.tmdb = r.external_id.parse().ok(),
            RefProvider::Anilist => ids.anilist = r.external_id.parse().ok(),
            RefProvider::Imdb => ids.imdb = Some(r.external_id),
            RefProvider::Tvdb => ids.tvdb = r.external_id.parse().ok(),
            RefProvider::Mal => {}
        }
    }
    Ok(titles)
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

impl Title {
    /// The ids of the movie, or of the episode's show.
    pub(crate) fn kind_and_ids(&self) -> (MediaKind, &TitleIds) {
        match self {
            Self::Movie { ids } => (MediaKind::Movie, ids),
            Self::Episode { show, .. } => (MediaKind::Show, show),
        }
    }

    /// Number an episode as the title it was matched to does.
    fn renumber(&mut self, at: matching::Renumbered) {
        if let (Self::Episode { season, number, .. }, Some(at)) = (self, at) {
            (*season, *number) = at;
        }
    }
}

/// A change to a user's watch history, or to where they resume a title.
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
    Progress {
        /// Where to resume, and `None` when that was cleared.
        position: Option<ResumePoint>,
    },
}

impl Change {
    pub(crate) fn kind(&self) -> WatchChangeKind {
        match self {
            Self::Play { .. } => WatchChangeKind::Play,
            Self::Unwatched => WatchChangeKind::Unwatched,
            Self::Progress { .. } => WatchChangeKind::Progress,
        }
    }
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

    /// Which of `titles` the user may play, with links to them, and to each
    /// playable episode of a show when `episodes` are wanted.
    fn availability<'a>(
        &'a self,
        link: &'a ServiceLink,
        titles: &'a [Wanted],
        episodes: bool,
    ) -> ServiceFuture<'a, Vec<Playable>>;

    /// Tell the service that the link was ended.
    fn end<'a>(&'a self, link: &'a ServiceLink) -> ServiceFuture<'a, ()>;
}
