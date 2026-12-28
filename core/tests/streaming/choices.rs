//! What the user decides about titles that matched nothing exactly.

use stacks_core::entity::enums::HeldReason;
use stacks_core::media::Provider;
use stacks_core::streaming::{ChoiceError, Unmatched, unmatched};

use super::titles::{entry, weekly};
use super::*;
use crate::streaming_world as world;

const SHOW: i32 = 1429;

impl World {
    async fn undecided(&self, user: Uuid) -> Vec<Unmatched> {
        let mut all = unmatched(&self.t.db, user).await.unwrap();
        all.sort_by_key(|u| u.id);
        all
    }

    /// A remake with the title of the show, and Ada tracks the older one: so
    /// which of them a play is of is hers to say.
    async fn with_a_remake(&self) -> (media::Model, media::Model) {
        self.providers
            .add_show(SHOW, "Fruits", vec![(1, weekly(1, 60, "2019-04-06"))]);
        self.providers.add_entries(vec![
            entry(1, "Fruits", ("2001-07-05", "2001-12-27"), 26),
            entry(2, "Fruits", ("2019-04-06", "2019-09-21"), 25),
            entry(3, "Fruits 2nd Season", ("2020-04-07", "2020-09-22"), 25),
        ]);
        let old = self.fetch(Provider::AniList, 1).await;
        let new = self.fetch(Provider::AniList, 2).await;
        let first = PlayBatch::Episodes(vec![(1, 1)]);
        self.log(&old, first, Some(ago(9000))).await;
        (old, new)
    }
}

#[tokio::test]
async fn the_user_picks_the_title_once_and_the_season_follows() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let (_, new) = w.with_a_remake().await;
    let play = |number, hours| finished(episode(tmdb(SHOW), 1, number), ago(hours));
    w.receive(&den, &[play(4, 7), play(3, 9)]).await;
    w.receive(&attic, &[play(3, 8)]).await;
    w.run_jobs().await;
    let [undecided] = &w.undecided(w.ada.id).await[..] else {
        panic!("one season to decide")
    };
    assert_eq!(undecided.name.as_deref(), Some("Fruits"));
    assert_eq!(undecided.ids, tmdb(SHOW));
    assert_eq!(
        (undecided.season, &undecided.episodes[..]),
        (Some(1), &[3, 4][..])
    );
    assert_eq!(undecided.servers, ["Attic", "Den"]);
    assert_eq!(undecided.reason, HeldReason::SeveralMatches);
    let events = w.events().await;
    let oldest = events.iter().map(|event| event.at.to_utc()).min();
    assert_eq!(Some(undecided.since), oldest);

    let receiver = w.receiver();
    receiver
        .choose(w.ada.id, undecided.id, &new, Some((1, 3)))
        .await
        .unwrap();
    assert!(w.undecided(w.ada.id).await.is_empty());
    // In the order they were made: Den's, Attic's, and the next episode.
    assert_eq!(w.episodes_of(&new).await, [(1, 3), (1, 3), (1, 4)]);
    w.receive(&attic, &[play(5, 2)]).await;
    assert_eq!(w.tally(&new).await, (4, 0));
    assert_eq!(w.state(episode(tmdb(SHOW), 1, 5)).await.unwrap().plays, 1);

    // Past its last episode the season is in another title, and an earlier
    // one was never decided.
    w.receive(&den, &[play(26, 1), play(2, 1)]).await;
    let left = w.undecided(w.ada.id).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].episodes, [2, 26]);
    let third = w.fetch(Provider::AniList, 3).await;
    receiver
        .choose(w.ada.id, left[0].id, &new, Some((1, 2)))
        .await
        .unwrap();
    let left = w.undecided(w.ada.id).await;
    assert_eq!(left[0].episodes, [26]);
    receiver
        .choose(w.ada.id, left[0].id, &third, Some((1, 1)))
        .await
        .unwrap();
    w.receive(&den, &[play(27, 1)]).await;
    assert_eq!(w.episodes_of(&third).await, [(1, 1), (1, 2)]);
}

#[tokio::test]
async fn a_choice_is_its_users_alone() {
    let w = world!();
    let den = w.linked("Den").await;
    let (old, new) = w.with_a_remake().await;
    let play = |number| finished(episode(tmdb(SHOW), 1, number), ago(1));
    w.receive(&den, &[play(1)]).await;
    w.run_jobs().await;
    let id = w.undecided(w.ada.id).await[0].id;
    let eve = common::user(&w.t.db).await;
    let theirs = w.receiver().choose(eve.id, id, &new, Some((1, 1))).await;
    assert!(matches!(theirs, Err(ChoiceError::NotFound)));
    w.receiver()
        .choose(w.ada.id, id, &new, Some((1, 1)))
        .await
        .unwrap();

    w.sql(&format!("UPDATE beam_links SET user_id = '{}'", eve.id))
        .await;
    let den = beam_link::Entity::find_by_id(den.id)
        .one(&w.t.db)
        .await
        .unwrap()
        .unwrap();
    let mine = PlayBatch::Episodes(vec![(1, 1)]);
    w.library
        .log_plays(eve.id, &old, mine, None, PlaySource::Manual, None)
        .await
        .unwrap();
    w.receive(&den, &[play(2)]).await;
    assert_eq!(w.undecided(eve.id).await.len(), 1);
}

#[tokio::test]
async fn what_is_dismissed_stays_out() {
    let w = world!();
    let den = w.linked("Den").await;
    let (old, new) = w.with_a_remake().await;
    let play = |number| finished(episode(tmdb(SHOW), 1, number), ago(1));
    w.receive(&den, &[play(3), play(4)]).await;
    w.run_jobs().await;
    let id = w.undecided(w.ada.id).await[0].id;
    w.receiver().dismiss(w.ada.id, id).await.unwrap();
    assert!(w.undecided(w.ada.id).await.is_empty());
    w.receive(&den, &[play(5)]).await;
    assert!(w.undecided(w.ada.id).await.is_empty());
    assert_eq!((w.tally(&old).await, w.tally(&new).await), ((1, 0), (0, 0)));
    let again = w.receiver().dismiss(w.ada.id, id).await;
    assert!(matches!(again, Err(ChoiceError::NotFound)));
}

#[tokio::test]
async fn a_choice_that_cannot_be_is_refused() {
    let w = world!();
    let den = w.linked("Den").await;
    let (_, new) = w.with_a_remake().await;
    let dune = common::movie(&w.t.db, 1).await;
    let show = w.fetch(Provider::Tmdb, SHOW).await;
    w.receive(&den, &[finished(episode(tmdb(SHOW), 1, 1), ago(1))])
        .await;
    let receiver = w.receiver();
    let waiting = w.events().await[0].id;
    let early = receiver.choose(w.ada.id, waiting, &new, Some((1, 1))).await;
    assert!(matches!(early, Err(ChoiceError::NotFound)), "it waits");
    w.run_jobs().await;
    let id = w.undecided(w.ada.id).await[0].id;
    let kind = receiver.choose(w.ada.id, id, &dune, None).await;
    assert!(matches!(kind, Err(ChoiceError::WrongKind)));
    for (title, at) in [
        (&new, (1, 26)),
        (&new, (1, 0)),
        (&new, (2, 1)),
        (&show, (1, 61)),
        (&show, (2, 1)),
    ] {
        let none = receiver.choose(w.ada.id, id, title, Some(at)).await;
        assert!(matches!(none, Err(ChoiceError::NoSuchEpisode)), "{at:?}");
    }
    assert_eq!(common::count(&w.t.db, "anime_choices").await, 0);
    // Chosen, the TMDB show is as good as any.
    receiver
        .choose(w.ada.id, id, &show, Some((1, 60)))
        .await
        .unwrap();
    assert_eq!(w.episodes_of(&show).await, [(1, 60)]);
}

/// A movie, by an id or by none at all.
#[tokio::test]
async fn a_movie_is_decided_the_same_way() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let nameless = || Title::Movie {
        ids: TitleIds::default(),
    };
    let by_imdb = || Title::Movie {
        ids: TitleIds {
            imdb: Some("tt0000009".into()),
            ..TitleIds::default()
        },
    };
    w.receive(
        &den,
        &[
            finished(by_imdb(), ago(9)),
            finished(nameless(), ago(8)),
            finished(nameless(), ago(7)),
            finished(by_imdb(), ago(6)),
        ],
    )
    .await;
    let all = w.undecided(w.ada.id).await;
    assert_eq!(all.len(), 3, "the two of one id are one");
    assert!(
        all.iter()
            .all(|u| u.season.is_none() && u.episodes.is_empty())
    );
    let receiver = w.receiver();
    receiver
        .choose(w.ada.id, all[0].id, &dune, None)
        .await
        .unwrap();
    assert_eq!(w.tally(&dune).await, (2, 0));
    // Without an id there is nothing to know the next one by.
    receiver
        .choose(w.ada.id, all[1].id, &dune, None)
        .await
        .unwrap();
    assert_eq!(w.tally(&dune).await, (3, 0));
    receiver.dismiss(w.ada.id, all[2].id).await.unwrap();
    assert!(w.undecided(w.ada.id).await.is_empty());
    w.receive(&den, &[finished(nameless(), ago(1))]).await;
    assert_eq!(w.undecided(w.ada.id).await.len(), 1);
}
