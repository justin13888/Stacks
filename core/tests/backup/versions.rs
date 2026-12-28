//! Backups older releases wrote.

use super::*;
use crate::test_db;

#[tokio::test]
async fn a_v0_fixture_is_upgraded_and_restored() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let report = backup::restore(
        &t.db,
        ada.id,
        &fixture("backup-v0.json"),
        RestoreOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(report.read_version, 0);
    assert_eq!(report.entries.inserted, 2);
    let library = LibraryService::new(t.db.clone());
    let all = library.all(ada.id).await.unwrap();
    assert_eq!(all.len(), 2);
    let fight_club = all.iter().find(|v| v.entry.score == Some(90)).unwrap();
    assert_eq!(fight_club.entry.status, EntryStatus::Completed);
    let runs = library.runs(ada.id, fight_club.media.id).await.unwrap();
    assert_eq!(runs[0].completed_on, NaiveDate::from_ymd_opt(2024, 2, 11));
}
