//! Where a user can resume, in a backup.

use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use stacks_core::entity::enums::PlaySource;
use stacks_core::import_export::backup::{
    self, Backup, RestoreError, RestoreMode, RestoreOptions, RestoreReport,
};
use stacks_core::library::{LibraryService, PlayBatch};
use uuid::Uuid;

use super::dataset::{stop, titles};
use super::{bytes, common, export};
use crate::test_db;

async fn restore(
    db: &sea_orm::DatabaseConnection,
    user: Uuid,
    backup: &Backup,
    mode: RestoreMode,
) -> RestoreReport {
    let options = RestoreOptions {
        mode,
        dry_run: false,
    };
    backup::restore(db, user, &bytes(backup), options)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_newest_position_wins_unless_what_is_there_is_kept() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let ada = common::user(&t.db).await;
    // A movie and an episode, neither in the library.
    stop(&t.db, ada.id, &pool[0], 0, true).await;
    stop(&t.db, ada.id, &pool[1], 2, true).await;
    let old = export(&t.db, ada.id).await;
    assert!(old.entries.is_empty());
    assert_eq!(old.titles.len(), 2, "their titles are in the document");
    let [movie, episode] = &old.positions[..] else {
        panic!("two positions")
    };
    assert_eq!(movie.episode, None);
    let numbers = episode.episode.as_ref().map(|e| (e.season, e.number));
    assert_eq!(numbers, Some((1, 2)));

    // Both cleared since: an older position does not come back.
    stop(&t.db, ada.id, &pool[0], 0, false).await;
    stop(&t.db, ada.id, &pool[1], 2, false).await;
    let cleared = export(&t.db, ada.id).await;
    for mode in [RestoreMode::Merge, RestoreMode::Overwrite] {
        let report = restore(&t.db, ada.id, &old, mode).await;
        assert_eq!(report.positions.unchanged, 2, "{mode:?}");
        assert_eq!(export(&t.db, ada.id).await.positions, cleared.positions);
    }

    // Into an account that is behind, the newer one goes in.
    let eve = common::user(&t.db).await;
    let report = restore(&t.db, eve.id, &old, RestoreMode::Merge).await;
    assert_eq!(report.positions.inserted, 2);
    let report = restore(&t.db, eve.id, &cleared, RestoreMode::Skip).await;
    assert_eq!(report.positions.skipped, 2);
    let hers = async || export(&t.db, eve.id).await.positions;
    assert!(hers().await.iter().all(|p| p.position_ms.is_some()));
    let report = restore(&t.db, eve.id, &cleared, RestoreMode::Merge).await;
    assert_eq!(report.positions.updated, 2);
    assert!(hers().await.iter().all(|p| p.position_ms.is_none()));
}

#[tokio::test]
async fn a_restored_play_clears_an_older_position() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let (ada, eve) = (common::user(&t.db).await, common::user(&t.db).await);
    stop(&t.db, eve.id, &pool[0], 0, true).await;
    let library = LibraryService::new(t.db.clone());
    let (movie, source) = (PlayBatch::Movie, PlaySource::Manual);
    library
        .log_plays(ada.id, &pool[0], movie, None, source, None)
        .await
        .unwrap();
    let watched = export(&t.db, ada.id).await;
    restore(&t.db, eve.id, &watched, RestoreMode::Merge).await;
    let left = export(&t.db, eve.id).await.positions;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].position_ms, None);
    assert_eq!(
        left[0].changed_at,
        watched.entries[0].runs[0].plays[0].created_at
    );
}

/// Otherwise nothing could replace it before that time.
#[tokio::test]
async fn a_position_from_the_future_counts_as_restored_now() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let (ada, eve) = (common::user(&t.db).await, common::user(&t.db).await);
    stop(&t.db, ada.id, &pool[0], 0, true).await;
    t.db.execute_unprepared("UPDATE resume_positions SET changed_at = now() + interval '1 year'")
        .await
        .unwrap();
    let ahead = export(&t.db, ada.id).await;
    restore(&t.db, eve.id, &ahead, RestoreMode::Merge).await;
    let hers = export(&t.db, eve.id).await.positions;
    assert!(hers[0].changed_at <= stacks_core::db::now());
}

#[tokio::test]
async fn a_position_that_contradicts_itself_is_invalid() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let ada = common::user(&t.db).await;
    stop(&t.db, ada.id, &pool[1], 1, true).await;
    let doc = serde_json::to_value(export(&t.db, ada.id).await).unwrap();
    let edits: [(&str, Value); 6] = [
        ("/positions/0/title_id", json!(ada.id)),
        ("/positions/0/episode", Value::Null),
        ("/positions/0/episode/number", json!(-1)),
        ("/positions/0/position_ms", json!(-1)),
        ("/positions/0/duration_ms", json!(0)),
        ("/positions/0/position_ms", Value::Null),
    ];
    for (member, value) in edits {
        let mut doc = doc.clone();
        *doc.pointer_mut(member).unwrap() = value;
        let options = RestoreOptions::default();
        let refused = backup::restore(&t.db, ada.id, doc.to_string().as_bytes(), options).await;
        assert!(
            matches!(refused, Err(RestoreError::Invalid(_))),
            "{member}: {refused:?}"
        );
    }
}
