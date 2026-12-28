//! What goes to the linked servers.

use chrono::NaiveDate;
use stacks_core::entity::enums::{DatePrecision, ImportOutcome, ImportSource, LinkState};
use stacks_core::entity::{beam_link_sync, import_item};
use stacks_core::import_export::ImportEntry;
use stacks_core::import_export::import::pipeline::{self, AdoptError};
use stacks_core::import_export::models::ImportDate;
use stacks_core::user::UserService;

use super::*;
use crate::streaming_world as world;

fn is_unwatched(change: &WatchChange) -> bool {
    change.change == Change::Unwatched
}

#[tokio::test]
async fn a_change_made_here_goes_to_every_linked_server_in_order() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let db = &w.t.db;
    let (dune, show) = (common::movie(db, 1).await, common::show(db, 7).await);
    let at = ago(3);
    let first = w.log(&dune, PlayBatch::Movie, Some(at)).await;
    let second = w.log(&dune, PlayBatch::Movie, None).await;
    w.log(&show, PlayBatch::Episodes(vec![(1, 1), (1, 2)]), None)
        .await;
    w.library.void_play(w.ada.id, first[0].id).await.unwrap();
    w.library.void_play(w.ada.id, second[0].id).await.unwrap();
    w.library.restore_play(w.ada.id, first[0].id).await.unwrap();
    w.library
        .restore_play(w.ada.id, second[0].id)
        .await
        .unwrap();
    assert_eq!(w.send().await, 12);
    let sent = w.beams.take(&den);
    let play = |watched_at| Change::Play {
        watched_at,
        by_hand: true,
        count: None,
    };
    let said: Vec<_> = sent
        .iter()
        .map(|c| (c.title.clone(), c.change.clone()))
        .collect();
    assert_eq!(
        said,
        [
            (movie(1), play(Some(at))),
            (movie(1), play(None)),
            (episode(tmdb(7), 1, 1), play(None)),
            (episode(tmdb(7), 1, 2), play(None)),
            // Voiding the last live play only, and restoring the first.
            (movie(1), Change::Unwatched),
            (movie(1), play(Some(at))),
        ]
    );
    assert!(sent.is_sorted_by_key(|c| c.at));
    let there = w.beams.take(&attic);
    assert_eq!(there.len(), sent.len());
    assert!(there.iter().zip(&sent).all(|(a, b)| a.id != b.id));
    assert_eq!(common::count(db, "beam_outbox").await, 0);
}

/// Adopting an import writes its plays past `LibraryService`, and queues them
/// all the same.
#[tokio::test]
async fn imported_plays_go_to_every_linked_server() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let db = &w.t.db;
    let (dune, show) = (common::movie(db, 1).await, common::show(db, 7).await);
    let planned = common::movie(db, 2).await;
    let row = |status: &str| ImportEntry {
        source: "tmdb".into(),
        status: Some(status.to_owned()),
        ..Default::default()
    };
    let day = NaiveDate::from_ymd_opt(2024, 3, 2).unwrap();
    let completed = Some(ImportDate {
        date: day,
        precision: DatePrecision::Day,
    });
    let file = br#"[{"tmdb_id": 1, "title": "Dune", "media_type": "movie"}]"#.to_vec();
    let import = pipeline::submit(db, w.ada.id, ImportSource::TmdbJson, None, file, 1 << 20)
        .await
        .unwrap()
        .id;
    let rows = [
        (
            &dune,
            ImportEntry {
                completed,
                ..row("completed")
            },
        ),
        (
            &show,
            ImportEntry {
                progress: Some(2),
                ..row("watching")
            },
        ),
        (&planned, row("planning")),
    ];
    for (number, (title, entry)) in (1..).zip(rows) {
        import_item::ActiveModel {
            id: Set(Uuid::now_v7()),
            import_id: Set(import),
            row_number: Set(number),
            raw: Set(serde_json::to_value(entry).unwrap()),
            outcome: Set(ImportOutcome::Matched),
            matched_media_id: Set(Some(title.id)),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }
    w.sql("UPDATE imports SET status = 'planned'").await;
    // The first try only works the plans out.
    let unseen = pipeline::adopt(db, import).await;
    assert!(matches!(unseen, Err(AdoptError::Outdated(_))));
    assert_eq!(common::count(db, "beam_outbox").await, 0);
    pipeline::adopt(db, import).await.unwrap();

    assert_eq!(w.send().await, 6);
    let play = |watched_at| Change::Play {
        watched_at,
        by_hand: true,
        count: None,
    };
    let midnight = day.and_hms_opt(0, 0, 0).unwrap().and_utc();
    for link in [&den, &attic] {
        let sent = w.beams.take(link).into_iter();
        assert_eq!(
            sent.map(|c| (c.title, c.change)).collect::<Vec<_>>(),
            [
                (movie(1), play(Some(midnight))),
                (episode(tmdb(7), 1, 1), play(None)),
                (episode(tmdb(7), 1, 2), play(None)),
            ]
        );
    }
}

/// The change and what is to be sent of it are one transaction.
#[tokio::test]
async fn a_change_that_fails_is_not_sent() {
    let w = world!();
    w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    common::break_event_log(&w.t.db).await;
    let failed = w
        .library
        .log_plays(
            w.ada.id,
            &dune,
            PlayBatch::Movie,
            None,
            PlaySource::Manual,
            None,
        )
        .await;
    assert!(failed.is_err());
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
}

/// Two linked servers: what one says reaches the other, and never itself.
#[tokio::test]
async fn nothing_echoes_between_two_servers() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let dune = common::movie(&w.t.db, 1).await;
    let watched = finished(movie(1), ago(9));
    w.receive(&den, std::slice::from_ref(&watched)).await;
    w.send().await;
    assert_eq!(w.beams.take(&den), []);
    let [passed_on] = &w.beams.take(&attic)[..] else {
        panic!("one event")
    };
    assert_ne!(passed_on.id, watched.id);
    assert_eq!(
        (passed_on.at, &passed_on.change),
        (watched.at, &watched.change)
    );

    // Unwatching it there takes back Den's own play, and Attic hears of it.
    let undone = unwatched(movie(1), ago(2));
    w.receive(&den, std::slice::from_ref(&undone)).await;
    w.send().await;
    assert_eq!(w.beams.take(&den), []);
    let [passed_on] = &w.beams.take(&attic)[..] else {
        panic!("one event")
    };
    assert_eq!(passed_on.at, undone.at);
    assert!(is_unwatched(passed_on));
    assert_eq!(w.tally(&dune).await, (0, 1));

    // While the user's own play stands, the title is watched everywhere.
    w.log(&dune, PlayBatch::Movie, Some(ago(700))).await;
    w.receive(&den, &[finished(movie(1), Utc::now())]).await;
    w.send().await;
    w.beams.take(&attic);
    w.receive(&den, &[unwatched(movie(1), Utc::now())]).await;
    w.send().await;
    assert_eq!(w.beams.take(&attic), []);
    assert_eq!(w.tally(&dune).await, (1, 2));
}

/// A play that arrives after its unwatching is passed on with it, whether or
/// not the title had a run.
#[tokio::test]
async fn a_play_that_comes_undone_is_passed_on_undone() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    common::movie(&w.t.db, 1).await;
    for hours in [60, 30] {
        let undone = unwatched(movie(1), ago(hours - 10));
        let play = finished(movie(1), ago(hours));
        w.receive(&den, std::slice::from_ref(&undone)).await;
        w.receive(&den, std::slice::from_ref(&play)).await;
        w.send().await;
        assert_eq!(w.beams.take(&den), []);
        let told: Vec<_> = w.beams.take(&attic);
        let told: Vec<_> = told.into_iter().map(|c| (c.at, c.change)).collect();
        assert_eq!(told, [(play.at, play.change), (undone.at, undone.change)]);
    }
}

#[tokio::test]
async fn a_server_that_is_down_gets_everything_once_it_is_back() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let dune = common::movie(&w.t.db, 1).await;
    w.beams.with(|b| b.down.insert("Den".into()));
    for _ in 0..3 {
        w.log(&dune, PlayBatch::Movie, None).await;
        w.send().await;
    }
    assert_eq!(w.beams.take(&den), []);
    assert_eq!(w.beams.take(&attic).len(), 3, "the other does not wait");
    let sync = beam_link_sync::Entity::find_by_id(den.id)
        .one(&w.t.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sync.attempts, 3);
    let wait = sync.next_attempt_at.to_utc() - Utc::now();
    assert!((100..=120).contains(&wait.num_seconds()), "{wait}");

    // Not due yet, it is left alone.
    let before = w.beams.with(|b| b.requests);
    w.sender().pass().await.unwrap();
    assert_eq!(w.beams.with(|b| b.requests), before);

    // It takes the batch, and the answer is lost: the repeat has the same ids.
    w.beams.with(|b| {
        b.down.clear();
        b.lost_answers = 1;
    });
    assert_eq!(w.send().await, 0);
    assert_eq!(w.send().await, 3);
    assert_eq!(w.beams.with(|b| b.taken.len()), 6);
    let sent = w.beams.take(&den);
    assert_eq!(sent.len(), 3);
    assert!(sent.is_sorted_by_key(|c| c.at));
}

#[tokio::test]
async fn a_change_the_server_refuses_does_not_hold_up_the_rest() {
    let w = world!();
    let den = w.linked("Den").await;
    for id in 1..=3 {
        let title = common::movie(&w.t.db, id).await;
        w.log(&title, PlayBatch::Movie, None).await;
    }
    w.beams.with(|b| b.refuses = Some(2));
    assert_eq!(w.send().await, 2);
    let sent = w.beams.take(&den);
    assert_eq!(
        sent.iter().map(movie_of).collect::<Vec<_>>(),
        [Some(1), Some(3)]
    );
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
}

#[tokio::test]
async fn a_link_the_server_ended_ends_here() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    w.beams.with(|b| b.ended.insert(den.id));
    w.send().await;
    let link = beam_link::Entity::find_by_id(den.id).one(&w.t.db).await;
    assert_eq!(link.unwrap().unwrap().state, LinkState::Ended);
    w.log(&dune, PlayBatch::Movie, None).await;
    w.send().await;
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
    assert_eq!(w.beams.with(|b| b.requests), 1);
}

#[tokio::test]
async fn a_disabled_accounts_changes_wait() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    let users = UserService::new(w.t.db.clone());
    users.deactivate(w.ada.id).await.unwrap();
    assert_eq!(w.send().await, 0);
    users.reactivate(w.ada.id).await.unwrap();
    assert_eq!(w.send().await, 1);
    assert_eq!(w.beams.take(&den).len(), 1);
}

/// Two processes at once: a link is served by one of them.
#[tokio::test]
async fn a_link_is_served_by_one_sender_at_a_time() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    w.sql("UPDATE beam_link_sync SET next_attempt_at = now()")
        .await;
    let (one, two) = (w.sender(), w.sender());
    let (one, two) = tokio::join!(one.pass(), two.pass());
    assert_eq!(one.unwrap() + two.unwrap(), 1);
    assert_eq!(w.beams.with(|b| b.taken.len()), 1);
    assert_eq!(w.beams.take(&den).len(), 1);
}
