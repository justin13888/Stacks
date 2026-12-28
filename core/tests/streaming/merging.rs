//! The first merge of a new link, and what a restored backup does to it.

use sea_orm::TransactionTrait;
use stacks_core::entity::beam_link_sync;
use stacks_core::import_export::backup::{self, Backup};
use stacks_core::streaming::merge;

use super::*;
use crate::streaming_world as world;

#[tokio::test]
async fn a_new_link_tells_what_was_watched_one_play_per_title() {
    let w = world!();
    let db = &w.t.db;
    let (dune, show) = (common::movie(db, 1).await, common::show(db, 7).await);
    let (undated, undone, gone) = (
        common::movie(db, 2).await,
        common::movie(db, 3).await,
        common::movie(db, 4).await,
    );
    let last = ago(48);
    for at in [ago(900), last, ago(100)] {
        w.log(&dune, PlayBatch::Movie, Some(at)).await;
    }
    w.log(&show, PlayBatch::Episodes(vec![(1, 1)]), Some(last))
        .await;
    let marked = w.log(&undated, PlayBatch::Movie, None).await;
    let play = w.log(&undone, PlayBatch::Movie, None).await;
    w.library.void_play(w.ada.id, play[0].id).await.unwrap();
    w.log(&gone, PlayBatch::Movie, None).await;
    w.library.delete(w.ada.id, gone.id).await.unwrap();

    let den = w.link("Den").await;
    // Watched on Den already, over this very link.
    w.receive(&den, &[finished(movie(5), last)]).await;
    w.settle().await;
    let mut sent = w.beams.take(&den);
    sent.sort_by_key(|c| (movie_of(c).is_none(), movie_of(c)));
    let play = |watched_at, count| Change::Play {
        watched_at,
        by_hand: false,
        count: Some(count),
    };
    let said: Vec<_> = sent
        .into_iter()
        .map(|c| (c.title, c.at, c.change))
        .collect();
    let logged = marked[0].created_at.to_utc();
    assert_eq!(
        said,
        [
            (movie(1), last, play(Some(last), 3)),
            (movie(2), logged, play(None, 1)),
            (episode(tmdb(7), 1, 1), last, play(Some(last), 1)),
        ]
    );
    // It happens once.
    w.settle().await;
    assert_eq!(w.beams.take(&den), []);
}

/// A library of more than one batch, and a restart between two of them.
#[tokio::test]
async fn a_merge_that_was_interrupted_goes_on_where_it_stopped() {
    let w = world!();
    let show = common::show(&w.t.db, 7).await;
    let episodes = 2 * i32::try_from(merge::BATCH).unwrap() + 30;
    let all = (1..=episodes).map(|n| (1, n)).collect();
    w.log(&show, PlayBatch::Episodes(all), Some(ago(48))).await;
    let den = w.link("Den").await;
    w.send().await;
    assert!(merge::next_batch(&w.t.db, den.id).await.unwrap());
    let queued = async || common::count(&w.t.db, "beam_outbox").await;
    assert_eq!(queued().await, 100);

    // The process dies in the next batch, which leaves nothing of it.
    w.sql(
        "CREATE FUNCTION test_crash() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'crash'; END $$; \
         CREATE TRIGGER test_crash BEFORE UPDATE ON beam_link_sync \
         FOR EACH ROW EXECUTE FUNCTION test_crash()",
    )
    .await;
    assert!(merge::next_batch(&w.t.db, den.id).await.is_err());
    assert_eq!(queued().await, 100);
    w.sql("DROP TRIGGER test_crash ON beam_link_sync").await;

    // What is watched meanwhile goes out as well.
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    w.settle().await;
    let sent = w.beams.take(&den);
    let numbers: HashSet<i32> = sent
        .iter()
        .filter_map(|c| match c.title {
            Title::Episode { number, .. } => Some(number),
            Title::Movie { .. } => None,
        })
        .collect();
    assert_eq!(numbers.len(), 230);
    let merged = sent
        .iter()
        .filter(|c| matches!(c.change, Change::Play { count: Some(_), .. }))
        .count();
    assert!((230..=231).contains(&merged), "each title once: {merged}");
    let sync = beam_link_sync::Entity::find().one(&w.t.db).await.unwrap();
    assert!(sync.unwrap().merged_at.is_some());
}

#[tokio::test]
async fn a_link_that_ended_is_not_merged() {
    let w = world!();
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    let den = w.link("Den").await;
    w.send().await;
    w.sql("UPDATE beam_links SET state = 'ended', ended_at = now()")
        .await;
    w.settle().await;
    assert_eq!(w.beams.take(&den), []);
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
}

/// A restored backup and a purge lock the links, then delete their cursors: a
/// batch that waits for one of them holds nothing it needs.
#[tokio::test]
async fn a_merge_locks_the_links_before_its_cursor() {
    let w = world!();
    let dune = common::movie(&w.t.db, 1).await;
    w.log(&dune, PlayBatch::Movie, None).await;
    let den = w.link("Den").await;
    w.send().await;
    let restore = w.t.db.begin().await.unwrap();
    restore
        .execute_unprepared("SELECT 1 FROM beam_links FOR NO KEY UPDATE")
        .await
        .unwrap();
    let db = w.t.second_pool().await;
    let batch = tokio::spawn(async move { merge::next_batch(&db, den.id).await });
    common::until_blocked(&w.t.db).await;
    restore
        .execute_unprepared("DELETE FROM beam_link_sync")
        .await
        .unwrap();
    restore.commit().await.unwrap();
    assert!(!batch.await.unwrap().unwrap(), "its cursor is gone");
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
}

#[tokio::test]
async fn a_restored_play_keeps_its_source_without_its_link() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    w.receive(&den, &[finished(movie(1), ago(30))]).await;
    let bytes = backup::export_backup(&w.t.db, w.ada.id).await;
    let document = serde_json::to_vec::<Backup>(&bytes.unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&document).contains("beam_event"));

    // Into another account, which has a link of its own.
    let eve = common::user(&w.t.db).await;
    w.sql(&format!(
        "INSERT INTO beam_links (user_id, peer, beam_account_id, beam_account_name) \
         VALUES ('{}', 'Den', 'eve', 'eve')",
        eve.id
    ))
    .await;
    w.settle().await;
    let links = beam_link::Entity::find().all(&w.t.db).await.unwrap();
    let hers = links.iter().find(|l| l.user_id == eve.id).unwrap();
    assert_eq!(w.beams.take(hers), []);
    backup::restore(&w.t.db, eve.id, &document, Default::default())
        .await
        .unwrap();
    let [play] = &w.library.plays(eve.id, dune.id).await.unwrap()[..] else {
        panic!("one play")
    };
    assert_eq!((play.source, play.beam_event_id), (PlaySource::Beam, None));

    // Her server hears of what she gained, and Ada's keeps its own.
    w.settle().await;
    assert_eq!(w.beams.take(hers).len(), 1);
    assert_eq!(w.beams.take(&den), []);
    w.receive(hers, &[unwatched(movie(1), Utc::now())]).await;
    let plays = w.library.plays(eve.id, dune.id).await.unwrap();
    assert!(plays[0].voided_at.is_none(), "it is not from her link");
}

/// A backup holds a void the account has since lost: the title is unwatched
/// there too.
#[tokio::test]
async fn a_restored_void_is_sent() {
    let w = world!();
    let den = w.linked("Den").await;
    let dune = common::movie(&w.t.db, 1).await;
    let play = w.log(&dune, PlayBatch::Movie, None).await;
    w.library.void_play(w.ada.id, play[0].id).await.unwrap();
    let document = backup::export_backup(&w.t.db, w.ada.id).await.unwrap();
    // As the account was before.
    w.sql("UPDATE plays SET voided_at = NULL").await;
    w.settle().await;
    w.beams.take(&den);
    let document = serde_json::to_vec(&document).unwrap();
    backup::restore(&w.t.db, w.ada.id, &document, Default::default())
        .await
        .unwrap();
    w.settle().await;
    let sent = w.beams.take(&den);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].change, Change::Unwatched);
}
