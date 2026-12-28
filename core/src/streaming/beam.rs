//! Beam as a [`StreamingService`]: `stacks-link`'s client and wire types,
//! turned into this module's own.

use std::sync::Arc;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use stacks_link::ClientError;
use stacks_link::wire::{
    AvailabilityQuery, AvailableTitle, EndLink, LinkChange, LinkEvent, LinkEventBatch,
    LinkListItem, LinkPlay, LinkPosition, LinkProgress, LinkTitle, LinkTitleIds, LinkUnwatched,
    MAX_EVENTS, WatchState,
};

use super::availability::{Offer, Playable, PlayableEpisode, Wanted};
use super::lists::ListedTitle;
use super::{
    Change, ServiceError, ServiceFuture, ServiceLink, StreamingService, Title, TitleIds,
    WatchChange, WatchedState,
};
use crate::entity::enums::MediaKind;
use crate::library::ResumePoint;
use crate::peers::{BeamPeer, Peers};

/// The highest season or episode number that is taken for one.
const MAX_NUMBER: u32 = 10_000;

/// The longest file that is taken for one, in milliseconds: 30 days.
const MAX_LENGTH_MS: u64 = 30 * 24 * 60 * 60 * 1000;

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

    fn availability<'a>(
        &'a self,
        link: &'a ServiceLink,
        titles: &'a [Wanted],
        episodes: bool,
    ) -> ServiceFuture<'a, Vec<Playable>> {
        Box::pin(async move {
            let peer = self.named(link)?;
            let query = AvailabilityQuery {
                link: link.id,
                titles: titles.iter().map(wire_wanted).collect(),
                episodes,
            };
            match peer.client().availability(&query).await {
                Ok(answer) => Ok(playable(peer, answer.titles)),
                // An older Beam, which has no such operation.
                Err(ClientError::Status(status)) if status.as_u16() == 404 => Ok(Vec::new()),
                Err(e) => Err(e.into()),
            }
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
    fn named(&self, link: &ServiceLink) -> Result<&BeamPeer, ServiceError> {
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
        Change::Progress { position } => LinkChange::Progress(LinkProgress {
            title,
            position: position.map(wire_position),
        }),
    };
    LinkEvent::new(change.id, timestamp(change.at), what)
}

fn wire_position(point: ResumePoint) -> LinkPosition {
    LinkPosition {
        position_ms: u64::try_from(point.position_ms).unwrap_or_default(),
        duration_ms: point.duration_ms.and_then(|ms| ms.try_into().ok()),
    }
}

/// Where a Beam server says to resume, or `None` when no file is that long. A
/// length that cannot be the file's is left out.
fn point(position: LinkPosition) -> Option<ResumePoint> {
    let ms = |ms: u64| i64::try_from(ms).ok().filter(|_| ms <= MAX_LENGTH_MS);
    let position_ms = ms(position.position_ms)?;
    Some(ResumePoint {
        position_ms,
        duration_ms: position
            .duration_ms
            .and_then(ms)
            .filter(|length| *length > 0 && *length >= position_ms),
    })
}

fn wire_ids(ids: &TitleIds) -> LinkTitleIds {
    LinkTitleIds {
        tmdb: ids.tmdb.and_then(|id| id.try_into().ok()),
        imdb: ids.imdb.clone(),
        tvdb: ids.tvdb,
        anilist: ids.anilist.and_then(|id| id.try_into().ok()),
    }
}

fn wire_wanted(wanted: &Wanted) -> LinkTitle {
    wire_whole(wanted.kind, &wanted.ids)
}

/// A movie or a show, rather than an episode.
fn wire_whole(kind: MediaKind, ids: &TitleIds) -> LinkTitle {
    let ids = wire_ids(ids);
    match kind {
        MediaKind::Movie => LinkTitle::Movie { ids },
        MediaKind::Show => LinkTitle::Show { ids },
    }
}

/// A title of a user's list, as Beam reads it, with the address `url` of its
/// Stacks page.
pub fn wire_item(title: ListedTitle, url: String) -> LinkListItem {
    LinkListItem {
        title: wire_whole(title.id.kind, &title.ids),
        name: title.name,
        year: title.year,
        url,
    }
}

/// What a Beam server says can be played there. A link that leads anywhere
/// but to the address its users open is dropped, and so is its title.
fn playable(peer: &BeamPeer, titles: Vec<AvailableTitle>) -> Vec<Playable> {
    let small = |n: u32| i32::try_from(n).ok().filter(|_| n <= MAX_NUMBER);
    let mut foreign = 0_usize;
    let mut own = |url: &String| {
        let own = peer.address().contains(url);
        foreign += usize::from(!own);
        own
    };
    let mut out = Vec::new();
    for title in titles {
        let Ok(index) = usize::try_from(title.index) else {
            continue;
        };
        if !own(&title.url) {
            continue;
        }
        let episodes = title.episodes.into_iter().filter(|e| own(&e.url));
        let episodes = episodes.filter_map(|e| {
            Some(PlayableEpisode {
                season: small(e.season)?,
                number: small(e.number)?,
                url: e.url,
            })
        });
        let offer = Offer {
            episodes: episodes.collect(),
            url: title.url,
        };
        out.push(Playable { index, offer });
    }
    if foreign > 0 {
        tracing::warn!(peer = %peer.name(), dropped = foreign,
            "a Beam server sent links that are not under its configured address");
    }
    out
}

fn wire_title(title: &Title) -> LinkTitle {
    let number = |n: i32| u32::try_from(n).unwrap_or_default();
    match title {
        Title::Movie { ids: movie } => LinkTitle::Movie {
            ids: wire_ids(movie),
        },
        Title::Episode {
            show,
            season,
            number: episode,
            air_date,
        } => LinkTitle::Episode {
            show: wire_ids(show),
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
/// of a kind this server does not know, or about nothing that can be watched or
/// no place in it.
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
        LinkChange::Progress(progress) => {
            let position = match progress.position {
                Some(position) => Some(point(position)?),
                None => None,
            };
            (title(progress.title)?, Change::Progress { position })
        }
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
        changed_at: state.changed_at.map(timestamp),
        position: state.position.map(wire_position),
        position_changed_at: state.position_changed_at.map(timestamp),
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
        let movie = Title::Movie { ids };
        let stopped = Change::Progress {
            position: Some(ResumePoint {
                position_ms: 1_380_000,
                duration_ms: Some(8_340_000),
            }),
        };
        let cleared = Change::Progress { position: None };
        for (title, change) in [
            (episode.clone(), play),
            (movie.clone(), Change::Unwatched),
            (episode, stopped),
            (movie, cleared),
        ] {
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
    fn a_position_beyond_reason_is_no_position() {
        let at = |position_ms, duration_ms| {
            point(LinkPosition {
                position_ms,
                duration_ms,
            })
            .map(|p| (p.position_ms, p.duration_ms))
        };
        assert_eq!(at(0, Some(5)), Some((0, Some(5))));
        assert_eq!(at(5, Some(5)), Some((5, Some(5))));
        // A length that is not the file's.
        for length in [None, Some(0), Some(4), Some(u64::MAX)] {
            assert_eq!(at(5, length), Some((5, None)), "{length:?}");
        }
        assert!(at(MAX_LENGTH_MS, None).is_some());
        assert_eq!(at(MAX_LENGTH_MS + 1, None), None);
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
