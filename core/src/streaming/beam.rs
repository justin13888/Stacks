//! Beam as a [`StreamingService`]: `stacks-link`'s client and wire types,
//! turned into this module's own.

use std::sync::Arc;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use stacks_link::ClientError;
use stacks_link::wire::{
    EndLink, LinkChange, LinkEvent, LinkEventBatch, LinkPlay, LinkTitle, LinkTitleIds,
    LinkUnwatched, MAX_EVENTS, WatchState,
};

use super::{
    Change, ServiceError, ServiceFuture, ServiceLink, StreamingService, Title, TitleIds,
    WatchChange, WatchedState,
};
use crate::peers::Peers;

/// The highest season or episode number that is taken for one.
const MAX_NUMBER: u32 = 10_000;

/// The longest IMDb id, as the protocol has it.
const MAX_IMDB: usize = 16;

/// The Beam servers the administrator named.
pub struct Beam {
    peers: Arc<Peers>,
}

impl Beam {
    pub fn new(peers: Arc<Peers>) -> Self {
        Self { peers }
    }
}

impl From<ClientError> for ServiceError {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::LinkEnded => Self::Ended,
            // The protocol's list of what the same request would meet again.
            ClientError::Status(status) if matches!(status.as_u16(), 400 | 413 | 422) => {
                Self::Refused(e.to_string())
            }
            e => Self::Later(e.to_string()),
        }
    }
}

impl StreamingService for Beam {
    fn deliver<'a>(
        &'a self,
        link: &'a ServiceLink,
        changes: &'a [WatchChange],
    ) -> ServiceFuture<'a, ()> {
        Box::pin(async move {
            let peer = self.named(link)?;
            for batch in changes.chunks(MAX_EVENTS) {
                let batch = LinkEventBatch {
                    link: link.id,
                    events: batch.iter().map(sent).collect(),
                };
                peer.client().deliver_events(&batch).await?;
            }
            Ok(())
        })
    }

    fn end<'a>(&'a self, link: &'a ServiceLink) -> ServiceFuture<'a, ()> {
        Box::pin(async move {
            let ended = EndLink { link: link.id };
            Ok(self.named(link)?.client().end_link(&ended).await?)
        })
    }
}

impl Beam {
    fn named(&self, link: &ServiceLink) -> Result<&crate::peers::BeamPeer, ServiceError> {
        self.peers
            .named(&link.server)
            .ok_or_else(|| ServiceError::Later("the server is not configured".to_owned()))
    }
}

fn timestamp(at: DateTime<Utc>) -> jiff::Timestamp {
    jiff::Timestamp::from_microsecond(at.timestamp_micros()).unwrap_or(jiff::Timestamp::MAX)
}

/// A peer's instant, unless it is one no database holds.
fn instant(at: jiff::Timestamp) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_micros(at.as_microsecond()).filter(|at| at.year() >= 1800)
}

/// A change as Beam is told of it.
fn sent(change: &WatchChange) -> LinkEvent {
    let title = wire_title(&change.title);
    let what = match &change.change {
        Change::Play {
            watched_at,
            by_hand,
            count,
        } => LinkChange::Play(LinkPlay {
            title,
            watched_at: watched_at.map(timestamp),
            by_hand: *by_hand,
            count: count.and_then(|n| u32::try_from(n).ok()),
        }),
        Change::Unwatched => LinkChange::Unwatched(LinkUnwatched { title }),
    };
    LinkEvent::new(change.id, timestamp(change.at), what)
}

fn wire_title(title: &Title) -> LinkTitle {
    let ids = |ids: &TitleIds| LinkTitleIds {
        tmdb: ids.tmdb.and_then(|id| id.try_into().ok()),
        imdb: ids.imdb.clone(),
        tvdb: ids.tvdb,
        anilist: ids.anilist.and_then(|id| id.try_into().ok()),
    };
    let number = |n: i32| u32::try_from(n).unwrap_or_default();
    match title {
        Title::Movie { ids: movie } => LinkTitle::Movie { ids: ids(movie) },
        Title::Episode {
            show,
            season,
            number: episode,
            air_date,
        } => LinkTitle::Episode {
            show: ids(show),
            season: number(*season),
            number: number(*episode),
            air_date: air_date.and_then(|d| {
                let year = i16::try_from(d.year()).ok()?;
                let (month, day) = (i8::try_from(d.month()).ok()?, i8::try_from(d.day()).ok()?);
                jiff::civil::Date::new(year, month, day).ok()
            }),
        },
    }
}

/// An event of a Beam server's, or `None` for one to acknowledge and ignore:
/// of a kind this server does not know, a resume position, or about nothing
/// that can be watched.
pub fn received(event: LinkEvent) -> Option<WatchChange> {
    let (id, at) = (event.id, instant(event.at)?);
    let (title, change) = match event.into_change()? {
        LinkChange::Play(play) => (
            title(play.title)?,
            Change::Play {
                watched_at: play.watched_at.and_then(instant),
                by_hand: play.by_hand,
                count: play
                    .count
                    .map(|n| i32::try_from(n).unwrap_or(i32::MAX).max(1)),
            },
        ),
        LinkChange::Unwatched(unwatched) => (title(unwatched.title)?, Change::Unwatched),
        LinkChange::Progress(_) => return None,
    };
    Some(WatchChange {
        id,
        at,
        title,
        change,
    })
}

/// A title of a Beam server's, or `None` for a show, which is not watched
/// itself, or an episode numbered beyond reason.
pub fn title(title: LinkTitle) -> Option<Title> {
    match title {
        LinkTitle::Movie { ids } => Some(Title::Movie { ids: usable(ids) }),
        LinkTitle::Show { .. } => None,
        LinkTitle::Episode {
            show,
            season,
            number,
            air_date,
        } => {
            let small = |n: u32| i32::try_from(n).ok().filter(|_| n <= MAX_NUMBER);
            Some(Title::Episode {
                show: usable(show),
                season: small(season)?,
                number: small(number)?,
                air_date: air_date.and_then(|d| {
                    let (month, day) = (d.month().try_into().ok()?, d.day().try_into().ok()?);
                    NaiveDate::from_ymd_opt(d.year().into(), month, day)
                }),
            })
        }
    }
}

/// The ids that can name a title. One that cannot is left out.
fn usable(ids: LinkTitleIds) -> TitleIds {
    let small = |id: u64| i32::try_from(id).ok();
    TitleIds {
        tmdb: ids.tmdb.and_then(small),
        anilist: ids.anilist.and_then(small),
        imdb: ids.imdb.filter(|id| {
            let digits = id.strip_prefix("tt").unwrap_or_default();
            id.len() <= MAX_IMDB && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }),
        tvdb: ids.tvdb,
    }
}

/// The state of title `index` of a query, as Beam reads it.
pub fn wire_state(index: usize, state: &WatchedState) -> WatchState {
    WatchState {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        plays: state.plays,
        last_watched_at: state.last_watched_at.map(timestamp),
        changed_at: Some(timestamp(state.changed_at)),
        position: None,
        position_changed_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn a_change_reads_as_it_was_sent() {
        let ids = TitleIds {
            tmdb: Some(1429),
            anilist: Some(16498),
            imdb: Some("tt2560140".into()),
            tvdb: Some(267_440),
        };
        let play = Change::Play {
            watched_at: instant(at("2027-01-01T20:00:00.123456Z")),
            by_hand: true,
            count: Some(3),
        };
        let episode = Title::Episode {
            show: ids.clone(),
            season: 3,
            number: 1,
            air_date: NaiveDate::from_ymd_opt(2018, 7, 23),
        };
        for (title, change) in [(episode, play), (Title::Movie { ids }, Change::Unwatched)] {
            let change = WatchChange {
                id: uuid::Uuid::now_v7(),
                at: instant(at("2027-01-01T20:00:00Z")).unwrap(),
                title,
                change,
            };
            assert_eq!(received(sent(&change)), Some(change));
        }
    }

    #[test]
    fn an_id_that_names_nothing_is_left_out() {
        let ids = |imdb: &str| LinkTitleIds {
            tmdb: Some(u64::MAX),
            imdb: Some(imdb.to_owned()),
            tvdb: None,
            anilist: Some(21),
        };
        for wrong in ["", "tt", "137523", "tt13\u{0}", "tt12345678901234567"] {
            let left = usable(ids(wrong));
            assert_eq!((left.tmdb, left.imdb, left.anilist), (None, None, Some(21)));
        }
        assert_eq!(usable(ids("tt0137523")).imdb.as_deref(), Some("tt0137523"));
    }

    #[test]
    fn what_cannot_be_watched_is_ignored() {
        let ids = LinkTitleIds::default;
        assert_eq!(title(LinkTitle::Show { ids: ids() }), None);
        let numbered = |season, number| LinkTitle::Episode {
            show: ids(),
            season,
            number,
            air_date: None,
        };
        assert!(title(numbered(0, MAX_NUMBER)).is_some());
        assert_eq!(title(numbered(MAX_NUMBER + 1, 1)), None);
        assert_eq!(title(numbered(1, u32::MAX)), None);
    }

    #[test]
    fn a_time_no_database_holds_is_none() {
        assert_eq!(instant(jiff::Timestamp::MIN), None);
        assert!(instant(jiff::Timestamp::MAX).is_some());
    }
}
