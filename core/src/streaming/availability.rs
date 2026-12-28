//! Which titles a user can play on the servers they linked, and where.
//!
//! The servers are asked when titles are shown, for that user, and answer with
//! no more than the user may see. Nothing is stored: an answer is kept in
//! memory for a minute, under the link it came over, so no other user is ever
//! given it.
//!
//! A server that is slow or down costs little. Only a few requests to it are
//! under way at once, none for long, and a link it failed is left alone for a
//! while. The others answer all the same.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::{ServiceError, ServiceLink, StreamingService, TitleIds, numbering, title_ids};
use crate::entity::beam_link;
use crate::entity::enums::{LinkState, MediaKind};
use crate::links::Links;
use crate::media::anime_match::store::Held;
use crate::media::{MediaId, Provider, catalog};
use crate::peers::Peers;

/// The most titles to ask about at once.
pub const MAX_TITLES: usize = 100;

/// How many answers are kept before old ones make room.
const MAX_KEPT: usize = 10_000;

/// A movie or a show to ask a server for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub kind: MediaKind,
    pub ids: TitleIds,
}

/// A title of a request that the user can play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playable {
    /// Its place among the titles asked for.
    pub index: usize,
    pub offer: Offer,
}

/// Where a title is played. Every address is under the one its server is
/// configured with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub url: String,
    /// The playable episodes of a show, when they were asked for.
    pub episodes: Vec<PlayableEpisode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayableEpisode {
    pub season: i32,
    pub number: i32,
    pub url: String,
}

/// A title the user can play on at least one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub title: MediaId,
    /// By the administrator's names for the servers, in their order.
    pub servers: Vec<(String, Offer)>,
}

/// What the user's servers said of some titles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    /// In the order they were asked for. The others cannot be played.
    pub titles: Vec<Available>,
    /// The servers that did not answer.
    pub unanswered: Vec<String>,
}

/// How much is asked of the servers.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How long an answer is kept.
    pub keep: Duration,
    /// How long a server has to answer, half of which a request may spend
    /// waiting for its turn.
    pub patience: Duration,
    /// How long a link is not used after its server failed it.
    pub rest: Duration,
    /// How many requests one server has at once.
    pub at_once: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            keep: Duration::from_secs(60),
            patience: Duration::from_secs(3),
            rest: Duration::from_secs(15),
            at_once: 8,
        }
    }
}

/// Asks the linked servers, and remembers what they said for a moment.
pub struct Availability {
    peers: Arc<Peers>,
    service: Arc<dyn StreamingService>,
    pace: Pace,
    /// By the server's name, so that a slow one holds up no other.
    slots: HashMap<String, Semaphore>,
    kept: Mutex<Kept>,
}

/// A link, a title, and whether its episodes were asked for.
type Question = (Uuid, MediaId, bool);

#[derive(Default)]
struct Kept {
    /// Until when each answer counts: `None` for a title the user cannot play.
    answers: HashMap<Question, (Instant, Option<Offer>)>,
    /// Until when a link is left alone.
    resting: HashMap<Uuid, Instant>,
}

impl Kept {
    fn make_room(&mut self, now: Instant) {
        self.resting.retain(|_, until| *until > now);
        if self.answers.len() >= MAX_KEPT {
            self.answers.retain(|_, (until, _)| *until > now);
        }
        if self.answers.len() >= MAX_KEPT {
            self.answers.clear();
        }
    }
}

/// What to ask for a title.
struct Ask {
    wanted: Wanted,
    /// The season that holds an AniList entry, when `wanted` is its show.
    held: Option<Held>,
}

impl Ask {
    /// What a server's offer of [`wanted`](Self::wanted) means for the title.
    /// An AniList entry is one season of the show: it can be played when one
    /// of its episodes can, which are numbered from 1.
    fn read(&self, offer: Offer) -> Option<Offer> {
        let Some(held) = &self.held else {
            return Some(offer);
        };
        let episodes: Vec<_> = offer
            .episodes
            .into_iter()
            .filter(|e| e.season == held.season)
            .filter_map(|e| {
                Some(PlayableEpisode {
                    season: 1,
                    number: held.episode_of(e.number)?,
                    url: e.url,
                })
            })
            .collect();
        (!episodes.is_empty()).then_some(Offer {
            url: offer.url,
            episodes,
        })
    }
}

impl Availability {
    pub fn new(peers: Arc<Peers>, service: Arc<dyn StreamingService>, pace: Pace) -> Self {
        let slots = peers
            .beam_servers()
            .iter()
            .map(|peer| (peer.name().to_owned(), Semaphore::new(pace.at_once)))
            .collect();
        Self {
            peers,
            service,
            pace,
            slots,
            kept: Mutex::default(),
        }
    }

    /// Which of `titles`, at most [`MAX_TITLES`], the user can play, and on
    /// which of their linked servers. A server that does not answer is no
    /// error.
    pub async fn of_titles(
        &self,
        db: &DatabaseConnection,
        user_id: Uuid,
        titles: &[MediaId],
        episodes: bool,
    ) -> Result<Answers, DbErr> {
        let links = self.links_of(db, user_id).await?;
        let mut seen = HashSet::new();
        let titles: Vec<&MediaId> = titles.iter().filter(|id| seen.insert(*id)).collect();
        let mut known: Vec<HashMap<&MediaId, Option<Offer>>> = links
            .iter()
            .map(|link| self.kept_for(link.id, &titles, episodes))
            .collect();
        let unknown: Vec<&MediaId> = titles
            .iter()
            .copied()
            .filter(|id| known.iter().any(|known| !known.contains_key(id)))
            .collect();
        let asks = asks(db, &unknown).await?;

        // No database connection is held while the servers are asked.
        let answered = links.iter().zip(&known).map(|(link, known)| {
            let missing = asks.iter().filter(|(id, _)| !known.contains_key(id));
            self.ask(link, missing.collect(), episodes)
        });
        let answered = futures::future::join_all(answered).await;

        let mut out = Answers::default();
        for ((link, known), answered) in links.iter().zip(&mut known).zip(answered) {
            match answered {
                Ok(offers) => known.extend(offers),
                Err(ServiceError::Ended) => {
                    let links = Links::new(db.clone(), self.peers.clone());
                    links.end_by_peer(&link.server, link.id).await?;
                    known.clear();
                }
                Err(_) => out.unanswered.push(link.server.clone()),
            }
        }
        for title in titles {
            let servers: Vec<_> = links
                .iter()
                .zip(&mut known)
                .filter_map(|(link, known)| Some((link.server.clone(), known.remove(title)??)))
                .collect();
            if !servers.is_empty() {
                out.titles.push(Available {
                    title: title.clone(),
                    servers,
                });
            }
        }
        Ok(out)
    }

    /// The user's active links with servers that are configured, in the
    /// administrator's order.
    async fn links_of(
        &self,
        db: &DatabaseConnection,
        user_id: Uuid,
    ) -> Result<Vec<ServiceLink>, DbErr> {
        if self.slots.is_empty() {
            return Ok(Vec::new());
        }
        let links = Links::new(db.clone(), self.peers.clone())
            .of_user(user_id)
            .await?;
        let active = |name: &str| {
            let on = |l: &&beam_link::Model| l.state == LinkState::Active && l.peer == name;
            links.iter().find(on)
        };
        let servers = self.peers.beam_servers().iter();
        Ok(servers
            .filter_map(|peer| active(peer.name()))
            .map(|link| ServiceLink {
                id: link.id,
                server: link.peer.clone(),
            })
            .collect())
    }

    fn with_kept<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        f(&mut self.kept.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The answers over a link that still count.
    fn kept_for<'a>(
        &self,
        link_id: Uuid,
        titles: &[&'a MediaId],
        episodes: bool,
    ) -> HashMap<&'a MediaId, Option<Offer>> {
        let now = Instant::now();
        self.with_kept(|kept| {
            let answer = |id: &'a MediaId| {
                let question = (link_id, id.clone(), episodes);
                let (until, offer) = kept.answers.get(&question)?;
                (*until > now).then(|| (id, offer.clone()))
            };
            titles.iter().copied().filter_map(answer).collect()
        })
    }

    /// Ask one server, unless it failed the link a moment ago.
    async fn ask<'a>(
        &self,
        link: &ServiceLink,
        asks: Vec<&(&'a MediaId, Ask)>,
        episodes: bool,
    ) -> Result<Vec<(&'a MediaId, Option<Offer>)>, ServiceError> {
        if asks.is_empty() {
            return Ok(Vec::new());
        }
        let rests = self.with_kept(|kept| {
            let until = kept.resting.get(&link.id);
            until.is_some_and(|until| *until > Instant::now())
        });
        if rests {
            return Err(ServiceError::Later("it failed a moment ago".to_owned()));
        }
        let answered = tokio::time::timeout(self.pace.patience, self.request(link, asks, episodes))
            .await
            .unwrap_or_else(|_| Err(ServiceError::Later("it did not answer in time".to_owned())));
        let now = Instant::now();
        match &answered {
            Ok(offers) => self.with_kept(|kept| {
                kept.make_room(now);
                kept.answers.extend(offers.iter().map(|(id, offer)| {
                    let question = (link.id, (*id).clone(), episodes);
                    (question, (now + self.pace.keep, offer.clone()))
                }));
            }),
            Err(ServiceError::Ended) => {}
            Err(e) => {
                tracing::warn!(peer = %link.server, link = %link.id, error = %e,
                    "a server did not say what can be played");
                self.with_kept(|kept| {
                    kept.make_room(now);
                    kept.resting.insert(link.id, now + self.pace.rest);
                });
            }
        }
        answered
    }

    /// Every title's offer over a link. Episodes are listed for the entries
    /// that depend on them even when nobody wants to see them.
    async fn request<'a>(
        &self,
        link: &ServiceLink,
        asks: Vec<&(&'a MediaId, Ask)>,
        episodes: bool,
    ) -> Result<Vec<(&'a MediaId, Option<Offer>)>, ServiceError> {
        let slots = self
            .slots
            .get(&link.server)
            .ok_or_else(|| ServiceError::Later("the server is not configured".to_owned()))?;
        // Whoever waits gives up before those it waits for do. It would
        // otherwise get its turn just as its own time runs out.
        let _slot = tokio::time::timeout(self.pace.patience / 2, slots.acquire())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| ServiceError::Later("too many requests wait for it".to_owned()))?;
        let (held, whole): (Vec<_>, Vec<_>) =
            asks.into_iter().partition(|(_, ask)| ask.held.is_some());
        let mut out = Vec::new();
        for (asks, listed) in [(whole, episodes), (held, true)] {
            if asks.is_empty() {
                continue;
            }
            let wanted: Vec<Wanted> = asks.iter().map(|(_, ask)| ask.wanted.clone()).collect();
            let playable = self.service.availability(link, &wanted, listed).await?;
            let mut offers: HashMap<usize, Offer> =
                playable.into_iter().map(|p| (p.index, p.offer)).collect();
            for (index, (id, ask)) in asks.into_iter().enumerate() {
                let mut offer = offers.remove(&index).and_then(|offer| ask.read(offer));
                if let Some(offer) = offer.as_mut().filter(|_| !episodes) {
                    offer.episodes.clear();
                }
                out.push((*id, offer));
            }
        }
        Ok(out)
    }
}

/// What to ask for each title: every id the catalog has for it, or only its
/// own when it was never stored. An AniList entry that one TMDB season holds
/// is asked for as that show.
async fn asks<'a, C: ConnectionTrait>(
    db: &C,
    titles: &[&'a MediaId],
) -> Result<Vec<(&'a MediaId, Ask)>, DbErr> {
    if titles.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<MediaId> = titles.iter().map(|id| (*id).clone()).collect();
    let stored = catalog::resolve_refs(db, &ids).await?;
    let known = title_ids(db, stored.values().copied()).await?;
    let mut asks: Vec<(&MediaId, TitleIds)> = titles
        .iter()
        .map(|id| {
            let known = stored.get(id).and_then(|row| known.get(row)).cloned();
            let mut ids = known.unwrap_or_default();
            match id.provider {
                Provider::Tmdb => ids.tmdb = Some(id.numeric),
                Provider::AniList => ids.anilist = Some(id.numeric),
            }
            (*id, ids)
        })
        .collect();
    let entry = |id: &MediaId, ids: &TitleIds| {
        ids.anilist
            .filter(|_| id.kind == MediaKind::Show && ids.tmdb.is_none())
    };
    let entries: Vec<i32> = asks.iter().filter_map(|(id, ids)| entry(id, ids)).collect();
    let mut seasons = numbering::seasons_holding(db, &entries).await?;
    Ok(asks
        .drain(..)
        .map(|(id, ids)| {
            let held = entry(id, &ids).and_then(|entry| seasons.remove(&entry));
            let (held, ids) = match held {
                Some((held, show)) => (Some(held), show),
                None => (None, ids),
            };
            let wanted = Wanted { kind: id.kind, ids };
            (id, Ask { wanted, held })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_expired_makes_room_before_what_still_counts() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let link = Uuid::nil();
        let question = |id: usize| {
            let id = i32::try_from(id).unwrap();
            let film = MediaId::new(Provider::Tmdb, MediaKind::Movie, id);
            (link, film, false)
        };
        let mut kept = Kept::default();
        kept.answers
            .extend((1..MAX_KEPT).map(|id| (question(id), (now, None))));
        kept.answers.insert(question(0), (later, None));
        kept.make_room(now);
        assert_eq!(kept.answers.keys().collect::<Vec<_>>(), [&question(0)]);

        // With one place left nothing goes; with none, everything does.
        kept.answers
            .extend((1..MAX_KEPT - 1).map(|id| (question(id), (later, None))));
        kept.make_room(now);
        assert_eq!(kept.answers.len(), MAX_KEPT - 1);
        kept.answers.insert(question(MAX_KEPT), (later, None));
        kept.make_room(now);
        assert!(kept.answers.is_empty());
    }
}
