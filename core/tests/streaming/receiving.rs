//! What a linked server sends.

use stacks_core::entity::enums::{BeamEventOutcome, EntryStatus};
use stacks_core::library::EntryPatch;
use stacks_core::links::LinkRefusal;
use stacks_core::media::catalog;
use stacks_core::user::UserService;

use super::*;
use crate::streaming_world as world;

#[tokio::test]
async fn a_finished_title_is_added_logged_and_completed_once() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let at = ago(30);
    let event = finished(movie(1), at);
    w.receive(&den, &[event.clone(), event.clone()]).await;
    w.receive(&den, std::slice::from_ref(&event)).await;
    let (one, two) = (w.receiver(), w.receiver());
    let again = || vec![event.clone()];
    let (one, two) = tokio::join!(one.receive(&den, again()), two.receive(&den, again()));
    one.unwrap();
    two.unwrap();

    let [play] = &w.plays(&dune).await.unwrap()[..] else {
        panic!("one play")
    };
    assert_eq!(play.source, PlaySource::Beam);
    assert_eq!(play.watched_at.unwrap().to_utc(), at);
    let entry = w.library.entry(w.ada.id, dune.id).await.unwrap().unwrap();
    assert_eq!(entry.status, EntryStatus::Completed);
    let [run] = &w.library.runs(w.ada.id, dune.id).await.unwrap()[..] else {
        panic!("one run")
    };
    let day = Some(at.date_naive());
    assert_eq!((run.started_on, run.completed_on), (day, day));

    // It says which event it came from, and the history that it is Beam's.
    let [received] = &w.events().await[..] else {
        panic!("one event")
    };
    assert_eq!(received.event_id, event.id);
    assert_eq!(received.outcome, BeamEventOutcome::Applied);
    assert_eq!(play.beam_event_id, Some(received.id));
}

#[tokio::test]
async fn an_event_id_is_unique_within_its_link_only() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let dune = common::movie(&w.t.db, 1).await;
    let event = finished(movie(1), ago(60));
    let mut other = finished(movie(1), ago(30));
    other.id = event.id;
    w.receive(&den, &[event]).await;
    w.receive(&attic, &[other]).await;
    assert_eq!(w.tally(&dune).await, (2, 0));
}

#[tokio::test]
async fn a_title_marked_watched_by_hand_has_no_viewing_date() {
    let w = world!();
    let den = w.linked("Den").await;
    let show = common::show(&w.t.db, 7).await;
    let mark = Change::Play {
        watched_at: None,
        by_hand: true,
        count: None,
    };
    w.receive(&den, &[changed(episode(tmdb(7), 1, 2), ago(1), mark)])
        .await;
    let [play] = &w.plays(&show).await.unwrap()[..] else {
        panic!("one play")
    };
    assert_eq!((play.watched_at, play.source), (None, PlaySource::Beam));
    let numbers = catalog::episode_numbers(&w.t.db, &[play.episode_id.unwrap()]).await;
    assert_eq!(numbers.unwrap().into_values().collect::<Vec<_>>(), [(1, 2)]);
}

#[tokio::test]
async fn a_deleted_title_stays_deleted() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, Some(ago(99))).await;
    w.library.delete(w.ada.id, dune.id).await.unwrap();
    w.receive(
        &den,
        &[finished(movie(1), ago(3)), unwatched(movie(1), ago(2))],
    )
    .await;
    let entry = w.library.entry(w.ada.id, dune.id).await.unwrap().unwrap();
    assert!(entry.deleted_at.is_some());
    assert_eq!(w.library.plays(w.ada.id, dune.id).await.unwrap().len(), 1);
    assert_eq!(w.state(movie(1)).await, None);
    let outcomes = w.events().await;
    assert!(
        outcomes
            .iter()
            .all(|e| e.outcome == BeamEventOutcome::Ignored)
    );
}

#[tokio::test]
async fn a_play_the_user_logged_by_hand_is_not_added_again() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let [logged] = &w.log(&dune, PlayBatch::Movie, Some(ago(20))).await[..] else {
        panic!("one play")
    };
    w.receive(&den, &[finished(movie(1), ago(10))]).await;
    assert_eq!(w.tally(&dune).await, (1, 0));
    w.receive(&den, &[finished(movie(1), ago(7))]).await;
    assert_eq!(w.tally(&dune).await, (2, 0), "13 hours later is another");

    // Undone, it is no reason to leave a newer one out.
    w.library.void_play(w.ada.id, logged.id).await.unwrap();
    w.receive(&den, &[finished(movie(1), ago(19))]).await;
    assert_eq!(w.tally(&dune).await, (2, 1));
}

#[tokio::test]
async fn unwatching_undoes_the_links_older_plays_and_no_others() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let dune = common::movie(&w.t.db, 1).await;
    let mine = w.log(&dune, PlayBatch::Movie, Some(ago(500))).await;
    w.receive(&attic, &[finished(movie(1), ago(300))]).await;
    w.receive(
        &den,
        &[
            finished(movie(1), ago(200)),
            finished(movie(1), ago(100)),
            finished(movie(1), ago(10)),
        ],
    )
    .await;
    w.receive(&den, &[unwatched(movie(1), ago(50))]).await;
    let plays = w.plays(&dune).await.unwrap();
    let voided: Vec<_> = plays.iter().filter(|p| p.voided_at.is_some()).collect();
    let when: Vec<_> = voided
        .iter()
        .map(|p| (Utc::now() - p.watched_at.unwrap().to_utc()).num_hours())
        .collect();
    assert_eq!(when, [200, 100]);
    assert!(voided.iter().all(|p| p.id != mine[0].id));

    // Restored from the history, it is newer than that unwatching.
    let back = voided[0].id;
    w.library.restore_play(w.ada.id, back).await.unwrap();
    w.receive(&den, &[unwatched(movie(1), ago(40))]).await;
    assert_eq!(w.tally(&dune).await, (4, 1));
    let now = Utc::now() + TimeDelta::seconds(1);
    w.receive(&den, &[unwatched(movie(1), now)]).await;
    assert_eq!(w.tally(&dune).await, (2, 3), "mine and Attic's stay");
}

/// Deliveries that arrive in another order end the same way.
#[tokio::test]
async fn reordered_events_end_as_if_they_had_arrived_in_order() {
    let w = world!();
    let den = w.linked("Den").await;
    let show = common::show(&w.t.db, 7).await;
    for (number, order) in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ]
    .into_iter()
    .enumerate()
    {
        let title = || episode(tmdb(7), 1, i32::try_from(number).unwrap() + 1);
        let history = [
            finished(title(), ago(30)),
            unwatched(title(), ago(20)),
            finished(title(), ago(5)),
        ];
        for at in order {
            w.receive(&den, &[history[at].clone()]).await;
        }
        let state = w.state(title()).await.unwrap();
        let last = history[2].at;
        assert_eq!(state.plays, 1, "{order:?}");
        assert_eq!(state.last_watched_at, Some(last), "{order:?}");
    }
    let (live, _) = w.tally(&show).await;
    assert_eq!(live, 6);
}

/// The unwatching comes first, and the title has no run to hold the play: it is
/// new to the library, or only planned. It ends as the ordered pair does.
#[tokio::test]
async fn a_late_play_of_a_title_without_a_run_is_kept_undone() {
    let w = world!();
    let den = w.linked("Den").await;
    let history = |title: Title| {
        let undone = unwatched(title.clone(), ago(20));
        (finished(title, ago(30)), undone)
    };
    let mut ends = Vec::new();
    for (id, planned, reordered) in [
        (1, false, false),
        (2, false, true),
        (3, true, false),
        (4, true, true),
    ] {
        let title = common::movie(&w.t.db, id).await;
        if planned {
            let plan = EntryPatch {
                status: Some(EntryStatus::Planning),
                ..Default::default()
            };
            w.library.upsert(w.ada.id, title.id, plan).await.unwrap();
        }
        let (play, undone) = history(movie(id));
        let at = undone.at;
        let mut events = [play, undone];
        if reordered {
            events.reverse();
        }
        for event in events {
            w.receive(&den, &[event]).await;
        }
        let [play] = &w.plays(&title).await.unwrap()[..] else {
            panic!("movie {id}: one play")
        };
        assert_eq!(play.voided_at.map(|v| v.to_utc()), Some(at), "movie {id}");
        assert_eq!(w.state(movie(id)).await.unwrap().plays, 0);
        let entry = w.library.entry(w.ada.id, title.id).await.unwrap().unwrap();
        let runs = w.library.runs(w.ada.id, title.id).await.unwrap();
        ends.push((entry.status, runs[0].started_on, runs[0].completed_on));
    }
    assert!(ends.iter().all(|end| *end == ends[0]), "{ends:?}");

    // The same for an episode.
    let show = common::show(&w.t.db, 7).await;
    let (play, undone) = history(episode(tmdb(7), 1, 2));
    w.receive(&den, &[undone]).await;
    w.receive(&den, &[play]).await;
    assert_eq!(w.tally(&show).await, (0, 1));
}

/// The user undid the title here while the server was away: what it then says
/// of the time before is history, and nothing newer is.
#[tokio::test]
async fn a_newer_change_made_here_wins() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let mine = w.log(&dune, PlayBatch::Movie, Some(ago(200))).await;
    w.library.void_play(w.ada.id, mine[0].id).await.unwrap();
    w.receive(&den, &[finished(movie(1), ago(3))]).await;
    assert_eq!(w.tally(&dune).await, (0, 2));
    assert_eq!(w.state(movie(1)).await.unwrap().plays, 0);

    let later = Utc::now() + TimeDelta::seconds(5);
    w.receive(&den, &[finished(movie(1), later)]).await;
    assert_eq!(w.tally(&dune).await, (1, 2));

    // Watched here after the server's unwatching, it stays watched.
    let arrival = common::movie(&w.t.db, 2).await;
    w.receive(&den, &[finished(movie(2), ago(90))]).await;
    w.log(&arrival, PlayBatch::Movie, Some(ago(1))).await;
    w.receive(&den, &[unwatched(movie(2), ago(50))]).await;
    assert_eq!(w.tally(&arrival).await, (1, 1));
}

#[tokio::test]
async fn a_time_in_the_future_counts_as_the_arrival() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.receive(
        &den,
        &[finished(movie(1), Utc::now() + TimeDelta::days(400))],
    )
    .await;
    let [play] = &w.plays(&dune).await.unwrap()[..] else {
        panic!("one play")
    };
    assert!(play.watched_at.unwrap() <= Utc::now());
    // So an unwatching with a right clock is newer.
    w.receive(&den, &[unwatched(movie(1), Utc::now())]).await;
    assert_eq!(w.tally(&dune).await, (0, 1));
}

#[tokio::test]
async fn a_rewatch_belongs_to_the_run_the_user_started() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.receive(&den, &[finished(movie(1), ago(24 * 90))]).await;
    w.library
        .start_rewatch(w.ada.id, dune.id, None)
        .await
        .unwrap();
    // Older than the first run's end, it finishes nothing.
    w.receive(&den, &[finished(movie(1), ago(24 * 120))]).await;
    let runs = w.library.runs(w.ada.id, dune.id).await.unwrap();
    assert_eq!(runs[1].completed_on, None);
    let at = ago(1);
    w.receive(&den, &[finished(movie(1), at)]).await;
    let runs = w.library.runs(w.ada.id, dune.id).await.unwrap();
    assert_eq!(runs[1].completed_on, Some(at.date_naive()));
    let plays = w.plays(&dune).await.unwrap();
    assert_eq!(plays.last().unwrap().run_id, runs[1].id);
}

#[tokio::test]
async fn a_merged_title_that_is_watched_already_gains_nothing() {
    let w = world!();
    let den = w.linked("Den").await;
    let (dune, arrival) = (
        common::movie(&w.t.db, 1).await,
        common::movie(&w.t.db, 2).await,
    );
    w.log(&dune, PlayBatch::Movie, Some(ago(900))).await;
    let merged = |id, at| {
        let play = Change::Play {
            watched_at: Some(at),
            by_hand: false,
            count: Some(4),
        };
        changed(movie(id), at, play)
    };
    w.receive(&den, &[merged(1, ago(300)), merged(2, ago(300))])
        .await;
    assert_eq!(w.tally(&dune).await, (1, 0));
    assert_eq!(w.tally(&arrival).await, (1, 0), "one play, not four");

    // Undone here since, it is not watched again by an old count.
    let play = w.plays(&arrival).await.unwrap()[0].id;
    w.library.void_play(w.ada.id, play).await.unwrap();
    w.receive(&den, &[merged(2, ago(200))]).await;
    assert_eq!(w.tally(&arrival).await, (0, 1));
}

#[tokio::test]
async fn a_disabled_account_receives_nothing_and_loses_nothing() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let users = UserService::new(w.t.db.clone());
    let event = finished(movie(1), ago(1));
    users.deactivate(w.ada.id).await.unwrap();
    let refused = w.receiver().receive(&den, vec![event.clone()]).await;
    assert!(matches!(
        refused,
        Err(ReceiveError::Refused(LinkRefusal::Suspended))
    ));
    users.reactivate(w.ada.id).await.unwrap();
    w.receive(&den, &[event]).await;
    assert_eq!(w.tally(&dune).await, (1, 0));
}

#[tokio::test]
async fn a_failure_leaves_the_event_to_be_sent_again() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let event = finished(movie(1), ago(1));
    common::break_event_log(&w.t.db).await;
    let failed = w.receiver().receive(&den, vec![event.clone()]).await;
    assert!(
        matches!(failed, Err(ReceiveError::Library(_))),
        "{failed:?}"
    );
    assert!(w.events().await.is_empty());
    common::repair_event_log(&w.t.db).await;
    w.receive(&den, &[event]).await;
    assert_eq!(w.tally(&dune).await, (1, 0));
}

#[tokio::test]
async fn a_watch_state_says_what_the_history_does() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    assert_eq!(w.state(movie(1)).await, None);
    assert_eq!(w.state(movie(99)).await, None);
    assert_eq!(w.state(episode(tmdb(7), 1, 1)).await, None);
    w.receive(&den, &[finished(movie(1), ago(9))]).await;
    let mine = w.log(&dune, PlayBatch::Movie, Some(ago(60))).await;
    let state = w.state(movie(1)).await.unwrap();
    assert_eq!(state.plays, 2);
    assert_eq!((Utc::now() - state.last_watched_at.unwrap()).num_hours(), 9);
    assert_eq!(state.changed_at, Some(mine[0].created_at.to_utc()));
    for play in w.plays(&dune).await.unwrap() {
        w.library.void_play(w.ada.id, play.id).await.unwrap();
    }
    let undone = w.state(movie(1)).await.unwrap();
    assert_eq!((undone.plays, undone.last_watched_at), (0, None));
    assert!(undone.changed_at > state.changed_at);
}
