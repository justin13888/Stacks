//! Anime seasons: where a play from a linked server lands, and as what one
//! made here is sent.

use chrono::NaiveDate;
use stacks_core::entity::enums::{BeamEventOutcome, HeldReason, MediaFormat};
use stacks_core::media::anilist::AnimeEntry;
use stacks_core::media::{MediaId, Provider, catalog};
use stacks_core::streaming::unmatched;

use super::titles::{chain, day, entry, weekly};
use super::*;
use crate::streaming_world as world;

pub const TITLE: &str = "Attack on Titan";

/// Attack on Titan's third season, which AniList has in two parts.
pub const SHOW: i32 = 1429;
pub const PART_1: i32 = 99147;
pub const PART_2: i32 = 104578;

fn attack_on_titan() -> Vec<AnimeEntry> {
    chain(vec![
        entry(16498, TITLE, ("2013-04-07", "2013-09-29"), 25),
        entry(
            PART_1,
            "Attack on Titan Season 3",
            ("2018-07-23", "2018-10-15"),
            12,
        ),
        entry(
            PART_2,
            "Attack on Titan Season 3 Part 2",
            ("2019-04-29", "2019-07-01"),
            10,
        ),
    ])
}

/// The two providers' halves of Attack on Titan.
pub fn split_in_two(w: &World) {
    let mut third = weekly(1, 12, "2018-07-23");
    third.extend(weekly(13, 10, "2019-04-29"));
    let seasons = vec![(1, weekly(1, 25, "2013-04-07")), (3, third)];
    w.providers.add_show(SHOW, TITLE, seasons);
    w.providers.add_entries(attack_on_titan());
}

impl World {
    /// A title of the catalog, if it is there.
    pub async fn title(&self, provider: Provider, id: i32) -> Option<media::Model> {
        let id = MediaId::new(provider, MediaKind::Show, id);
        catalog::find_by_ref(&self.t.db, &id).await.unwrap()
    }

    /// How many plays of a title count, and how many were undone.
    pub async fn tally_of(&self, provider: Provider, id: i32) -> (usize, usize) {
        match self.title(provider, id).await {
            Some(media) => self.tally(&media).await,
            None => (0, 0),
        }
    }

    /// Put a title in the catalog, as the providers of the test have it.
    pub async fn fetch(&self, provider: Provider, id: i32) -> media::Model {
        let id = MediaId::new(provider, MediaKind::Show, id);
        let metadata = Arc::new(self.providers.clone());
        stacks_core::media::MediaService::new(self.t.db.clone(), metadata)
            .ensure_in_catalog(&id)
            .await
            .unwrap()
    }

    /// The episode of `title` each of its plays is of.
    pub async fn episodes_of(&self, title: &media::Model) -> Vec<(i32, i32)> {
        let plays = self.plays(title).await.unwrap_or_default();
        let ids: Vec<Uuid> = plays.iter().filter_map(|p| p.episode_id).collect();
        let numbers = catalog::episode_numbers(&self.t.db, &ids).await.unwrap();
        ids.iter().map(|id| numbers[id]).collect()
    }

    pub async fn reasons(&self) -> Vec<HeldReason> {
        let events = self.events().await;
        events.iter().filter_map(|e| e.held_reason).collect()
    }
}

fn aired(show: TitleIds, season: i32, number: i32, on: &str) -> Title {
    Title::Episode {
        show,
        season,
        number,
        air_date: Some(day(on)),
    }
}

#[tokio::test]
async fn a_split_season_lands_in_both_of_its_entries() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    w.fetch(Provider::Tmdb, SHOW).await;
    let title = || aired(tmdb(SHOW), 3, 13, "2019-04-28");
    w.receive(
        &den,
        &[
            finished(episode(tmdb(SHOW), 3, 12), ago(9)),
            finished(title(), ago(8)),
        ],
    )
    .await;
    // It waits, and the user has nothing to decide yet.
    assert_eq!(w.reasons().await, [HeldReason::Waiting; 2]);
    let undecided = unmatched(&w.t.db, w.ada.id).await.unwrap();
    assert!(undecided.is_empty(), "{undecided:?}");
    assert_eq!(w.state(title()).await, None);

    w.run_jobs().await;
    assert!(w.reasons().await.is_empty());
    let first = w.title(Provider::AniList, PART_1).await.unwrap();
    let second = w.title(Provider::AniList, PART_2).await.unwrap();
    assert_eq!(w.episodes_of(&first).await, [(1, 12)]);
    assert_eq!(w.episodes_of(&second).await, [(1, 1)]);
    assert_eq!(w.tally_of(Provider::Tmdb, SHOW).await, (0, 0));
    // It is not asked about again, and answers for the entry.
    assert_eq!(w.state(title()).await.unwrap().plays, 1);
    w.receive(&den, &[unwatched(title(), ago(7))]).await;
    assert_eq!(w.tally(&second).await, (0, 1));
}

/// Everything of the season is as new as its show.
#[tokio::test]
async fn a_show_nobody_has_seen_waits_until_it_is_known_to_be_an_anime() {
    let w = world!();
    split_in_two(&w);
    let plain = || weekly(1, 3, "2020-01-01");
    w.providers
        .add_show(7, "Something Else", vec![(1, plain())]);
    w.providers
        .with(|t| t.shows.get_mut(&7).unwrap().anime = false);
    let den = w.linked("Den").await;
    w.receive(
        &den,
        &[
            finished(episode(tmdb(SHOW), 1, 25), ago(9)),
            finished(episode(tmdb(7), 1, 3), ago(8)),
            finished(episode(tmdb(404), 1, 1), ago(7)),
        ],
    )
    .await;
    assert_eq!(w.reasons().await, [HeldReason::Waiting; 3]);
    w.run_jobs().await;
    assert_eq!(w.tally_of(Provider::AniList, 16498).await, (1, 0));
    assert_eq!(w.tally_of(Provider::Tmdb, 7).await, (1, 0));
    assert_eq!(w.reasons().await, [HeldReason::NoMatch], "TMDB has no 404");
}

#[tokio::test]
async fn the_title_in_the_library_gets_the_play() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    // The TMDB show, at once and whatever AniList has.
    let show = w.fetch(Provider::Tmdb, SHOW).await;
    w.log(&show, PlayBatch::Episodes(vec![(1, 1)]), None).await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 13), ago(5))])
        .await;
    assert_eq!(w.episodes_of(&show).await, [(1, 1), (3, 13)]);

    // Deleted, it stays so under its other name too.
    w.library.delete(w.ada.id, show.id).await.unwrap();
    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 14), ago(4))])
        .await;
    w.run_jobs().await;
    assert_eq!(w.tally_of(Provider::AniList, PART_2).await, (0, 0));
    assert_eq!(
        w.events().await.last().unwrap().outcome,
        BeamEventOutcome::Ignored
    );

    // An entry the user tracks beside it does get its episodes.
    let part = w.fetch(Provider::AniList, PART_2).await;
    w.log(&part, PlayBatch::Episodes(vec![(1, 1)]), None).await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 15), ago(3))])
        .await;
    assert_eq!(w.episodes_of(&part).await, [(1, 1), (1, 3)]);
}

/// Both ids, and only the AniList entry in the catalog and the library.
#[tokio::test]
async fn both_ids_lead_through_the_show_and_not_to_the_entry_alone() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    let part = w.fetch(Provider::AniList, PART_1).await;
    w.log(&part, PlayBatch::Episodes(vec![(1, 2)]), None).await;
    let both = |show| TitleIds {
        anilist: Some(PART_1),
        ..tmdb(show)
    };
    w.receive(
        &den,
        &[
            finished(episode(both(SHOW), 3, 13), ago(9)),
            finished(episode(both(SHOW), 3, 3), ago(8)),
            finished(episode(both(SHOW), 1, 1), ago(7)),
            // TMDB has no such show, and its id is not passed over.
            finished(episode(both(404), 1, 5), ago(6)),
        ],
    )
    .await;
    assert_eq!(w.reasons().await, [HeldReason::Waiting; 4]);
    w.run_jobs().await;
    assert_eq!(w.reasons().await, [HeldReason::NoMatch]);
    assert_eq!(w.episodes_of(&part).await, [(1, 2), (1, 3)]);
    for (entry, of) in [(PART_2, (1, 1)), (16498, (1, 1))] {
        let title = w.title(Provider::AniList, entry).await.unwrap();
        assert_eq!(w.episodes_of(&title).await, [of], "{entry}");
    }
    assert_eq!(w.tally_of(Provider::Tmdb, SHOW).await, (0, 0));
}

/// The catalog's own AniList id of a show decides between it and a remake.
#[tokio::test]
async fn an_anilist_id_the_catalog_links_to_the_show_decides() {
    let w = world!();
    split_in_two(&w);
    w.providers
        .add_entries(vec![entry(1, TITLE, ("2001-04-07", "2001-09-29"), 25)]);
    let den = w.linked("Den").await;
    let show = w.fetch(Provider::Tmdb, SHOW).await;
    w.sql(&format!(
        "INSERT INTO media_refs (media_id, provider, kind, external_id) \
         VALUES ('{}', 'anilist', 'show', '{PART_1}')",
        show.id
    ))
    .await;
    w.receive(
        &den,
        &[
            finished(episode(tmdb(SHOW), 3, 13), ago(9)),
            finished(episode(tmdb(SHOW), 3, 12), ago(8)),
        ],
    )
    .await;
    w.run_jobs().await;
    let second = w.title(Provider::AniList, PART_2).await.unwrap();
    assert_eq!(w.episodes_of(&second).await, [(1, 1)]);
    // The linked entry is the show itself here, and keeps the show's numbers.
    assert_eq!(w.episodes_of(&show).await, [(3, 12)]);
}

#[tokio::test]
async fn an_outage_delays_a_match_and_never_makes_it_unmatched() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    // Tracked, so what cannot be placed would be the user's to decide.
    let part = w.fetch(Provider::AniList, PART_2).await;
    w.log(&part, PlayBatch::Episodes(vec![(1, 1)]), None).await;
    w.fetch(Provider::Tmdb, SHOW).await;
    for down in [Provider::AniList, Provider::Tmdb] {
        w.providers.down(Some(down));
        w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 14), ago(5))])
            .await;
        w.sql("UPDATE jobs SET run_at = now()").await;
        w.run_jobs().await;
        assert!(w.reasons().await.iter().all(|r| *r == HeldReason::Waiting));
        assert!(unmatched(&w.t.db, w.ada.id).await.unwrap().is_empty());
    }
    w.providers.down(None);
    // The run that failed comes back by itself.
    w.sql("UPDATE jobs SET run_at = now() WHERE status = 'pending'")
        .await;
    w.run_jobs().await;
    assert_eq!(w.episodes_of(&part).await, [(1, 1), (1, 2), (1, 2)]);
}

#[tokio::test]
async fn events_that_waited_are_applied_in_the_order_they_were_made() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    let title = || episode(tmdb(SHOW), 3, 13);
    // They arrive in another.
    w.receive(
        &den,
        &[
            finished(title(), ago(1)),
            unwatched(title(), ago(2)),
            finished(title(), ago(3)),
        ],
    )
    .await;
    w.run_jobs().await;
    assert_eq!(w.tally_of(Provider::AniList, PART_2).await, (1, 1));
    assert_eq!(w.state(title()).await.unwrap().plays, 1);
}

/// With nothing in the library, what no entry fits goes to TMDB's show.
#[tokio::test]
async fn an_episode_that_cannot_be_placed_goes_to_the_show_itself() {
    let w = world!();
    w.providers
        .add_show(SHOW, TITLE, vec![(1, weekly(1, 25, "2013-04-07"))]);
    // A remake, and no id to tell them apart.
    w.providers.add_entries(vec![
        entry(1, TITLE, ("2001-04-07", "2001-09-29"), 25),
        entry(2, TITLE, ("2013-04-07", "2013-09-29"), 25),
    ]);
    let den = w.linked("Den").await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 1, 1), ago(5))])
        .await;
    w.run_jobs().await;
    assert_eq!(w.tally_of(Provider::Tmdb, SHOW).await, (1, 0));

    // An exact id decides it, for whoever's server has it and nobody else.
    let eve = common::user(&w.t.db).await;
    w.sql(&format!("UPDATE beam_links SET user_id = '{}'", eve.id))
        .await;
    let both = TitleIds {
        anilist: Some(2),
        ..tmdb(SHOW)
    };
    let den = beam_link::Entity::find_by_id(den.id)
        .one(&w.t.db)
        .await
        .unwrap()
        .unwrap();
    w.receive(&den, &[finished(episode(both, 1, 2), ago(5))])
        .await;
    w.run_jobs().await;
    let named = w.title(Provider::AniList, 2).await.unwrap();
    assert!(w.library.entry(eve.id, named.id).await.unwrap().is_some());
    // Without it nothing is exact again, and one of the two is in her library.
    w.receive(&den, &[finished(episode(tmdb(SHOW), 1, 3), ago(5))])
        .await;
    assert_eq!(w.reasons().await, [HeldReason::SeveralMatches]);
}

#[tokio::test]
async fn a_season_still_airing_keeps_up_when_its_title_is_refreshed() {
    let w = world!();
    let start = Utc::now().date_naive() - TimeDelta::days(30);
    let week = |n: i64| start + TimeDelta::days(7 * n);
    let on = |date: NaiveDate| date.to_string();
    // Five episodes are out, and TMDB lists what is.
    let next = |number: i32, at: NaiveDate| {
        let mut entry = titles::airing(5, TITLE, &on(start), number, &format!("{at}T12:00:00Z"));
        entry.episodes = Some(12);
        entry
    };
    w.providers
        .add_show(SHOW, TITLE, vec![(1, weekly(1, 5, &on(start)))]);
    w.providers.add_entries(vec![next(6, week(5))]);
    let den = w.linked("Den").await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 1, 5), ago(5))])
        .await;
    w.run_jobs().await;
    let entry = w.title(Provider::AniList, 5).await.unwrap();
    assert_eq!(w.episodes_of(&entry).await, [(1, 5)]);

    // An episode comes out that nobody has listed: it waits rather than being
    // unmatched, once the providers were not just asked.
    w.sql("UPDATE anime_seasons SET checked_at = now() - interval '2 hours'")
        .await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 1, 6), ago(1))])
        .await;
    assert_eq!(w.reasons().await, [HeldReason::Waiting]);
    w.providers.with(|t| {
        // Made today, so the day apart does not matter.
        let listed = weekly(1, 6, &on(start - TimeDelta::days(5)));
        t.shows.get_mut(&SHOW).unwrap().seasons.insert(1, listed);
        t.entries = vec![AnimeEntry {
            run: Some((start - TimeDelta::days(5), None)),
            ..next(7, week(6))
        }];
    });
    w.sql("UPDATE media SET fetched_at = now() - interval '2 days'")
        .await;
    let metadata = Arc::new(w.providers.clone());
    let runner = JobRunner::new(JobContext::new(w.t.db.clone(), metadata));
    w.sql("DELETE FROM jobs").await;
    assert!(runner.schedule_refresh().await.unwrap());
    runner.run_once().await.unwrap();
    assert_eq!(w.episodes_of(&entry).await, [(1, 5), (1, 6)]);
}

#[tokio::test]
async fn an_entrys_episodes_are_sent_as_the_seasons_of_the_show() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    let part = w.fetch(Provider::AniList, PART_2).await;
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&part, PlayBatch::Episodes(vec![(1, 1), (1, 10)]), None)
        .await;
    w.log(&dune, PlayBatch::Movie, None).await;

    // Until the show is found, only the rest goes.
    w.providers.down(Some(Provider::AniList));
    w.send().await;
    w.run_jobs().await;
    w.send().await;
    let sent: Vec<_> = w.beams.take(&den).into_iter().map(|c| c.title).collect();
    assert_eq!(sent, [movie(1)]);
    w.providers.down(None);
    w.sql("UPDATE jobs SET run_at = now() WHERE status = 'pending'")
        .await;
    w.run_jobs().await;
    assert_eq!(w.send().await, 2);
    let sent: Vec<_> = w.beams.take(&den).into_iter().map(|c| c.title).collect();
    assert_eq!(
        sent,
        [
            aired(tmdb(SHOW), 3, 13, "2019-04-29"),
            aired(tmdb(SHOW), 3, 22, "2019-07-01"),
        ]
    );
    // The show is looked for once.
    let asked = w.providers.with(|t| t.asked.clone());
    w.log(&part, PlayBatch::Episodes(vec![(1, 2)]), None).await;
    assert_eq!(w.send().await, 1);
    assert_eq!(w.providers.with(|t| t.asked.clone()), asked);
}

/// Even one that came out while a season aired.
#[tokio::test]
async fn a_special_and_an_ova_are_sent_as_the_shows_specials() {
    let w = world!();
    let extra = |id, format, on| AnimeEntry {
        format: Some(format),
        ..entry(id, "Attack on Titan Extra", (on, on), 1)
    };
    w.providers.add_entries(chain(vec![
        entry(16498, TITLE, ("2013-04-07", "2013-09-29"), 25),
        extra(1, MediaFormat::Special, "2013-06-01"),
        extra(2, MediaFormat::Ova, "2013-12-09"),
    ]));
    let on = |number, date| titles::episode(number, Some(day(date)));
    let specials = vec![on(1, "2013-06-01"), on(2, "2013-12-09")];
    let seasons = vec![(0, specials), (1, weekly(1, 25, "2013-04-07"))];
    w.providers.add_show(SHOW, TITLE, seasons);
    let den = w.linked("Den").await;
    for id in [1, 2] {
        let title = w.fetch(Provider::AniList, id).await;
        w.log(&title, PlayBatch::Episodes(vec![(1, 1)]), None).await;
    }
    w.send().await;
    w.run_jobs().await;
    w.send().await;
    let sent: Vec<_> = w.beams.take(&den).into_iter().map(|c| c.title).collect();
    assert_eq!(
        sent,
        [
            aired(tmdb(SHOW), 0, 1, "2013-06-01"),
            aired(tmdb(SHOW), 0, 2, "2013-12-09"),
        ]
    );
}

#[tokio::test]
async fn an_entry_without_a_show_is_sent_by_its_own_id() {
    let w = world!();
    w.providers.add_entries(vec![
        entry(1, "Only Here", ("2020-01-05", "2020-03-22"), 12),
        entry(2, "In Two Shows", ("2020-01-05", "2020-03-22"), 12),
    ]);
    for id in [71, 72] {
        w.providers
            .add_show(id, "In Two Shows", vec![(1, weekly(1, 12, "2020-01-05"))]);
    }
    let den = w.linked("Den").await;
    for id in [1, 2] {
        let title = w.fetch(Provider::AniList, id).await;
        w.log(&title, PlayBatch::Episodes(vec![(1, 4)]), None).await;
    }
    w.send().await;
    w.run_jobs().await;
    w.send().await;
    let sent: Vec<_> = w.beams.take(&den).into_iter().map(|c| c.title).collect();
    let by_anilist = |id| TitleIds {
        anilist: Some(id),
        ..TitleIds::default()
    };
    assert_eq!(
        sent,
        [episode(by_anilist(1), 1, 4), episode(by_anilist(2), 1, 4)]
    );
}
