//! What a user can play: asked of each linked server, kept for its user, and
//! read as the title that was asked for.

use stacks_core::config::models::{BeamServerConfig, LinkConfig};
use stacks_core::entity::anime_season;
use stacks_core::links::Links;
use stacks_core::media::anime_match::store;
use stacks_core::media::{MediaId, Provider};
use stacks_core::streaming::Availability;
use stacks_core::streaming::availability::{Answers, MAX_TITLES, Offer, Pace, PlayableEpisode};
use stacks_link::SecretKey;

use super::anime::{PART_1, PART_2, SHOW, split_in_two};
use super::*;
use crate::streaming_world as world;

/// A title a server lets an account play: its TMDB or AniList id, and the
/// season and number of each episode.
#[derive(Clone)]
pub struct Shelved {
    pub ids: TitleIds,
    pub episodes: Vec<(i32, i32)>,
}

/// A request, until it is answered or given up.
struct UnderWay<'a>(&'a Beams);

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        self.0.with(|b| b.under_way -= 1);
    }
}

impl Beams {
    pub async fn play(
        &self,
        link: &ServiceLink,
        titles: &[Wanted],
        episodes: bool,
    ) -> Result<Vec<Playable>, ServiceError> {
        let slow = self.with(|b| {
            b.asked.push((link.id, titles.to_vec(), episodes));
            b.under_way += 1;
            b.most_under_way = b.most_under_way.max(b.under_way);
            b.slow.get(&link.server).copied()
        });
        let _under_way = UnderWay(self);
        if let Some(slow) = slow {
            tokio::time::sleep(slow).await;
        }
        self.with(|b| {
            if b.down.contains(&link.server) {
                return Err(ServiceError::Later("down".into()));
            }
            if b.ended.contains(&link.id) {
                return Err(ServiceError::Ended);
            }
            let shelf = b.shelves.get(&link.id).cloned().unwrap_or_default();
            let found = titles.iter().enumerate().filter_map(|(index, wanted)| {
                let same = |s: &&Shelved| {
                    let tmdb = s.ids.tmdb.is_some() && s.ids.tmdb == wanted.ids.tmdb;
                    tmdb || s.ids.anilist.is_some() && s.ids.anilist == wanted.ids.anilist
                };
                let shelved = shelf.iter().find(same)?;
                let listed = shelved.episodes.iter().filter(|_| episodes);
                let episodes = listed.map(|&(season, number)| PlayableEpisode {
                    season,
                    number,
                    url: format!("/s{season}e{number}"),
                });
                let offer = Offer {
                    url: "/title".into(),
                    episodes: episodes.collect(),
                };
                Some(Playable { index, offer })
            });
            Ok(found.collect())
        })
    }

    /// How often the servers were asked since the last time.
    fn times_asked(&self) -> usize {
        self.with(|b| std::mem::take(&mut b.asked).len())
    }
}

fn peers(names: &[&str]) -> Arc<Peers> {
    let config = |name: &&str| BeamServerConfig {
        name: (*name).to_owned(),
        address: format!("https://{name}.example.test"),
        fingerprint: SecretKey::generate().unwrap().0.fingerprint().to_string(),
        ..BeamServerConfig::default()
    };
    let config = LinkConfig {
        key: Some(SecretKey::generate().unwrap().1.expose().to_owned()),
        beam_servers: names.iter().map(config).collect(),
    };
    Arc::new(Peers::new(&config).unwrap())
}

impl World {
    fn availability(&self, names: &[&str], pace: Pace) -> Availability {
        Availability::new(peers(names), Arc::new(self.beams.clone()), pace)
    }

    fn shelve(&self, link: &beam_link::Model, ids: TitleIds, episodes: &[(i32, i32)]) {
        let shelved = Shelved {
            ids,
            episodes: episodes.to_vec(),
        };
        self.beams
            .with(|b| b.shelves.entry(link.id).or_default().push(shelved));
    }

    async fn playable(&self, of: &Availability, ids: &[MediaId], episodes: bool) -> Answers {
        of.of_titles(&self.t.db, self.ada.id, ids, episodes)
            .await
            .unwrap()
    }
}

/// Season, number and link.
type Episode = (i32, i32, String);

fn film(id: i32) -> MediaId {
    MediaId::new(Provider::Tmdb, MediaKind::Movie, id)
}

fn anime(id: i32) -> MediaId {
    MediaId::new(Provider::AniList, MediaKind::Show, id)
}

/// The servers with each title, and those that did not answer.
fn read(answers: &Answers) -> (Vec<(i32, Vec<&str>)>, Vec<&str>) {
    let titles = answers.titles.iter().map(|t| {
        let servers = t.servers.iter().map(|(name, _)| name.as_str());
        (t.title.numeric, servers.collect())
    });
    let unanswered = answers.unanswered.iter().map(String::as_str);
    (titles.collect(), unanswered.collect())
}

#[tokio::test]
async fn every_server_is_asked_once_a_minute() {
    let w = world!();
    let of = w.availability(&["Den", "Attic", "Shed"], Pace::default());
    let nothing = w.playable(&of, &[film(1)], false).await;
    assert_eq!(nothing, Answers::default());
    // The servers are named in the administrator's order, not the links'.
    let (attic, den) = (w.link("Attic").await, w.link("Den").await);
    // One the administrator no longer names is not asked.
    let gone = w.link("Gone").await;
    w.shelve(&gone, tmdb(1), &[]);
    w.shelve(&den, tmdb(1), &[]);
    w.shelve(&attic, tmdb(1), &[]);
    w.shelve(&attic, tmdb(2), &[]);

    let ids = [film(3), film(2), film(1), film(2)];
    let all = vec![(2, vec!["Attic"]), (1, vec!["Den", "Attic"])];
    for asked in [2, 0] {
        let answers = w.playable(&of, &ids, false).await;
        assert_eq!(read(&answers), (all.clone(), vec![]));
        assert_eq!(w.beams.times_asked(), asked);
    }
    // Only what is new is asked for.
    w.playable(&of, &[film(1), film(4)], false).await;
    w.beams.with(|b| {
        for (_, titles, _) in &b.asked {
            assert_eq!(
                titles.iter().map(|t| t.ids.tmdb).collect::<Vec<_>>(),
                [Some(4)]
            );
        }
    });

    // An answer that has expired is asked for again.
    let brief = Pace {
        keep: Duration::ZERO,
        ..Pace::default()
    };
    let of = w.availability(&["Den"], brief);
    w.beams.times_asked();
    w.playable(&of, &ids, false).await;
    w.beams.with(|b| b.shelves.clear());
    assert!(w.playable(&of, &ids, false).await.titles.is_empty());
    assert_eq!(w.beams.times_asked(), 2);
}

#[tokio::test]
async fn only_so_many_answers_are_kept() {
    let w = world!();
    let of = w.availability(&["Den"], Pace::default());
    w.link("Den").await;
    let films: Vec<_> = (1..=10_000).map(film).collect();
    for ids in films.chunks(MAX_TITLES) {
        w.playable(&of, ids, false).await;
    }
    assert_eq!(w.beams.times_asked(), 100);
    let first = &films[..MAX_TITLES];
    w.playable(&of, first, false).await;
    assert_eq!(w.beams.times_asked(), 0);
    // One more, and the others make room for it.
    w.playable(&of, &[film(10_001)], false).await;
    w.playable(&of, first, false).await;
    assert_eq!(w.beams.times_asked(), 2);
}

#[tokio::test]
async fn an_answer_is_its_users_alone() {
    let w = world!();
    let of = w.availability(&["Den"], Pace::default());
    let link = w.link("Den").await;
    w.shelve(&link, tmdb(1), &[]);
    assert_eq!(w.playable(&of, &[film(1)], false).await.titles.len(), 1);

    let eve = common::user(&w.t.db).await;
    let hers = of.of_titles(&w.t.db, eve.id, &[film(1)], false).await;
    assert_eq!(hers.unwrap(), Answers::default());
    // The answer goes with the link.
    let links = Links::new(w.t.db.clone(), Arc::default());
    links.end_by_user(w.ada.id, link.id).await.unwrap();
    assert_eq!(w.playable(&of, &[film(1)], false).await, Answers::default());
    assert_eq!(w.beams.times_asked(), 1);
}

#[tokio::test]
async fn a_server_that_fails_is_left_alone_for_a_while() {
    let w = world!();
    let pace = Pace {
        patience: Duration::from_millis(300),
        ..Pace::default()
    };
    let of = w.availability(&["Den", "Attic"], pace);
    let (den, attic) = (w.link("Den").await, w.link("Attic").await);
    w.shelve(&den, tmdb(1), &[]);
    w.shelve(&attic, tmdb(1), &[]);
    let hour = Duration::from_secs(3600);
    w.beams.with(|b| b.slow.insert("Den".into(), hour));
    for asked in [2, 0] {
        let answers = w.playable(&of, &[film(1)], false).await;
        assert_eq!(read(&answers), (vec![(1, vec!["Attic"])], vec!["Den"]));
        assert_eq!(w.beams.times_asked(), asked);
    }

    // Once it has rested it is asked again.
    let of = w.availability(
        &["Den"],
        Pace {
            rest: Duration::ZERO,
            ..pace
        },
    );
    w.beams.with(|b| {
        b.slow.clear();
        b.down.insert("Den".into());
    });
    let answers = w.playable(&of, &[film(1)], false).await;
    assert_eq!(read(&answers), (vec![], vec!["Den"]));
    w.beams.with(|b| b.down.clear());
    let answers = w.playable(&of, &[film(1)], false).await;
    assert_eq!(read(&answers), (vec![(1, vec!["Den"])], vec![]));
}

#[tokio::test]
async fn a_slow_server_has_only_so_many_requests_at_once() {
    let w = world!();
    let pace = Pace {
        patience: Duration::from_secs(1),
        at_once: 2,
        ..Pace::default()
    };
    let of = w.availability(&["Den"], pace);
    w.link("Den").await;
    let hour = Duration::from_secs(3600);
    w.beams.with(|b| b.slow.insert("Den".into(), hour));
    let ids: Vec<_> = (1..=6).map(|id| [film(id)]).collect();
    let all = ids.iter().map(|ids| w.playable(&of, ids, false));
    for answers in futures::future::join_all(all).await {
        assert_eq!(answers.unanswered, ["Den"]);
    }
    assert_eq!(w.beams.with(|b| (b.under_way, b.most_under_way)), (0, 2));
}

#[tokio::test]
async fn a_link_the_server_ended_ends_here() {
    let w = world!();
    let of = w.availability(&["Den"], Pace::default());
    let link = w.link("Den").await;
    w.beams.with(|b| b.ended.insert(link.id));
    assert_eq!(w.playable(&of, &[film(1)], false).await, Answers::default());
    let link = beam_link::Entity::find_by_id(link.id).one(&w.t.db).await;
    assert!(link.unwrap().unwrap().ended_at.is_some());
}

#[tokio::test]
async fn an_entry_of_a_matched_season_is_playable_by_its_own_episodes() {
    let w = world!();
    split_in_two(&w);
    let of = w.availability(&["Den"], Pace::default());
    let den = w.linked("Den").await;
    w.fetch(Provider::Tmdb, SHOW).await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 13), ago(8))])
        .await;
    w.run_jobs().await;
    // The show is there with the first season, and one of part 2.
    w.shelve(&den, tmdb(SHOW), &[(1, 1), (3, 14)]);
    // Without a match, by its own id.
    let exact = TitleIds {
        anilist: Some(21),
        ..TitleIds::default()
    };
    w.shelve(&den, exact, &[(1, 5)]);

    let ids = [anime(PART_1), anime(PART_2), anime(21)];
    let answers = w.playable(&of, &ids, true).await;
    let listed = |answers: &Answers| -> Vec<(i32, Vec<Episode>)> {
        let titles = answers.titles.iter().map(|t| {
            let episodes = t.servers[0].1.episodes.iter();
            let episodes = episodes.map(|e| (e.season, e.number, e.url.clone()));
            (t.title.numeric, episodes.collect())
        });
        titles.collect()
    };
    assert_eq!(
        listed(&answers),
        [
            (PART_2, vec![(1, 2, "/s3e14".to_owned())]),
            (21, vec![(1, 5, "/s1e5".to_owned())]),
        ]
    );
    // A grid learns the same, and lists none.
    let answers = w.playable(&of, &ids, false).await;
    assert_eq!(listed(&answers), [(PART_2, vec![]), (21, vec![])]);
}

#[tokio::test]
async fn an_entry_that_two_seasons_hold_is_in_neither() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    let show = w.fetch(Provider::Tmdb, SHOW).await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 13), ago(8))])
        .await;
    w.run_jobs().await;
    let held = async || {
        let held = store::held_by(&w.t.db, &[PART_1, PART_2]).await.unwrap();
        let mut seasons: Vec<_> = held.iter().map(|(id, held)| (*id, held.season)).collect();
        seasons.sort_unstable();
        seasons
    };
    assert_eq!(held().await, [(PART_1, 3), (PART_2, 3)]);

    // A fourth season holds part 2 as well.
    let third = store::season(&w.t.db, show.id, 3, None).await.unwrap();
    let third = third.unwrap();
    let mut parts = third.parts.clone();
    let of_part_2 = |part: &serde_json::Value| part["entry"] == PART_2;
    parts.as_array_mut().unwrap().retain(of_part_2);
    assert_eq!(parts.as_array().unwrap().len(), 1);
    let fourth = anime_season::ActiveModel {
        id: Set(Uuid::now_v7()),
        season: Set(4),
        parts: Set(parts),
        ..third.into()
    };
    let fourth = anime_season::Entity::insert(fourth);
    fourth.exec_without_returning(&w.t.db).await.unwrap();
    assert_eq!(held().await, [(PART_1, 3)]);

    // Its own id is asked for, so no episode of the show counts as its own.
    w.shelve(&den, tmdb(SHOW), &[(3, 1), (3, 14), (4, 14)]);
    let of = w.availability(&["Den"], Pace::default());
    let ids = [anime(PART_1), anime(PART_2)];
    let answers = w.playable(&of, &ids, false).await;
    assert_eq!(read(&answers), (vec![(PART_1, vec!["Den"])], vec![]));
    let mut asked: Vec<_> = w.beams.with(|b| {
        let titles = b.asked.iter().flat_map(|(_, titles, _)| titles);
        titles.map(|t| (t.ids.tmdb, t.ids.anilist)).collect()
    });
    asked.sort_unstable();
    assert_eq!(asked, [(None, Some(PART_2)), (Some(SHOW), None)]);
}
