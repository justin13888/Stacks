//! What an import stores beside its rows, against PostgreSQL 18: the parts
//! of the file Stacks did not keep, each row's own words, the user's tags,
//! and the rows that are not applied because something in them would have to
//! be made up. No row here reaches a metadata provider.

mod common;

use std::sync::Arc;

use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter};
use stacks_core::entity::enums::{ConflictStrategy, ImportOutcome, ImportSource, ImportStatus};
use stacks_core::entity::{import, import_item};
use stacks_core::import_export::ImportPipeline;
use stacks_core::import_export::import::apply::Unapplied;
use stacks_core::import_export::import::pipeline::{self, ResolveError};
use stacks_core::import_export::import::report::{Finding, FindingGroup};
use stacks_core::library::LibraryService;
use stacks_core::media::provider::{CameoProvider, ProviderSettings};
use stacks_core::media::{MediaId, Provider};
use stacks_core::tags::TagService;
use uuid::Uuid;

/// A MAL list of one entry with a field Stacks does not know, and one with a
/// status it does not.
const FILE: &str = r#"[ {"mal_id": 30, "title": "Evangelion", "status": "completed", "mood": "x"},
  {"mal_id": 1, "status":  "Abandoned"} ]"#;

async fn submit(db: &DatabaseConnection, user: Uuid, source: ImportSource, file: &str) -> Uuid {
    let strategy = ConflictStrategy::Merge;
    let bytes = file.as_bytes().to_vec();
    pipeline::submit(db, user, source, None, bytes, strategy, 1 << 20)
        .await
        .expect("the upload is accepted")
        .id
}

fn pipeline_for(db: &DatabaseConnection) -> ImportPipeline {
    let unused = CameoProvider::new("unused", &ProviderSettings::default()).unwrap();
    ImportPipeline::new(db.clone(), Arc::new(unused))
}

/// Link a MAL id to a title, as AniList's own link does, so a row with it is
/// matched without asking a provider.
async fn link_mal(db: &DatabaseConnection, media: Uuid, mal_id: i32) {
    db.execute_unprepared(&format!(
        "INSERT INTO media_refs (media_id, provider, kind, external_id, is_primary) \
         VALUES ('{media}', 'mal', 'show', '{mal_id}', false)"
    ))
    .await
    .unwrap();
}

async fn stored_rows(db: &DatabaseConnection, import_id: Uuid) -> Vec<import_item::Model> {
    let mut rows = import_item::Entity::find()
        .filter(import_item::Column::ImportId.eq(import_id))
        .all(db)
        .await
        .unwrap();
    rows.sort_by_key(|r| r.row_number);
    rows
}

#[tokio::test]
async fn an_import_keeps_what_the_file_said_and_what_was_not_kept() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let show = common::show(&t.db, 30).await;
    link_mal(&t.db, show.id, 30).await;
    let import_id = submit(&t.db, ada.id, ImportSource::MalJson, FILE).await;

    // Known from the upload on, before the job runs.
    let found = pipeline::findings(&t.db, import_id).await.unwrap();
    let mood = Finding {
        group: FindingGroup::Unexpected,
        row: Some(1),
        path: "$[0].mood".into(),
        value: "\"x\"".into(),
        reason: Some("Stacks does not know this field".into()),
    };
    let found = found.expect("recorded");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0], mood);
    assert_eq!(found[1].path, "$[1].status");
    let imp = pipeline::find_for_user(&t.db, ada.id, import_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (imp.no_place_count, imp.unexpected_count),
        (Some(0), Some(2))
    );
    assert_eq!(imp.findings, None, "a listing does not load them");

    let report = pipeline_for(&t.db).run(import_id).await.unwrap();
    assert_eq!(report.status, ImportStatus::Completed);
    assert_eq!((report.counts.applied, report.counts.failed), (1, 1));
    let rows = stored_rows(&t.db, import_id).await;
    assert_eq!(
        rows[1].original.as_deref(),
        Some(r#"{"mal_id": 1, "status":  "Abandoned"}"#),
        "the row as the file spaces it"
    );
    assert!(
        pipeline::items(&t.db, import_id)
            .await
            .unwrap()
            .iter()
            .all(|r| r.original.is_none()),
        "nor does reading the rows over and over"
    );
}

#[tokio::test]
async fn a_row_with_an_unknown_status_is_not_given_one() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let show = common::show(&t.db, 1).await;
    link_mal(&t.db, show.id, 1).await;
    // Its title is known, so only the status keeps it from being applied.
    let file = r#"[{"mal_id": 1, "status": "Abandoned"}]"#;
    let alone = submit(&t.db, ada.id, ImportSource::MalJson, file).await;
    let pipeline = pipeline_for(&t.db);
    let report = pipeline.run(alone).await.unwrap();
    assert_eq!((report.counts.total, report.counts.failed), (1, 1));
    let rows = stored_rows(&t.db, alone).await;
    let [row] = &rows[..] else { panic!("one row") };
    assert_eq!(row.outcome, ImportOutcome::Failed);
    assert!(row.error.as_deref().unwrap().contains("Abandoned"));
    assert_eq!(row.matched_media_id, None);
    let library = LibraryService::new(t.db.clone());
    assert!(library.get(ada.id, show.id).await.unwrap().is_none());

    // Nor by hand: choosing its title does not say its status.
    let title = MediaId::new(Provider::Tmdb, show.kind, 1);
    let refused = pipeline.resolve_item(alone, 1, &title).await;
    assert!(
        matches!(&refused, Err(ResolveError::NotApplicable(why)) if why.contains("Abandoned")),
        "{refused:?}"
    );
    assert!(library.get(ada.id, show.id).await.unwrap().is_none());
    // It can be set aside.
    let skipped = pipeline.skip_item(alone, 1).await.unwrap();
    assert_eq!(skipped.outcome, ImportOutcome::Skipped);
}

#[tokio::test]
async fn an_import_uploaded_before_findings_were_kept_gets_them_when_it_is_read() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let import_id = submit(
        &t.db,
        ada.id,
        ImportSource::MalJson,
        "[{\"mal_id\": 1, \"status\": \"x\"}]",
    )
    .await;
    t.db.execute_unprepared(
        "UPDATE imports SET findings = NULL, no_place_count = NULL, unexpected_count = NULL",
    )
    .await
    .unwrap();
    assert_eq!(pipeline::findings(&t.db, import_id).await.unwrap(), None);
    pipeline_for(&t.db).run(import_id).await.unwrap();
    let found = pipeline::findings(&t.db, import_id).await.unwrap();
    assert_eq!(found.map(|f| f.len()), Some(1));

    // One already read into rows goes on with them: its file is not read
    // again, by rules that may have changed since.
    t.db.execute_unprepared(
        "UPDATE imports SET original_file = 'not json'::bytea; \
         UPDATE import_items SET outcome = 'pending', error = NULL",
    )
    .await
    .unwrap();
    let again = pipeline_for(&t.db).run(import_id).await.unwrap();
    assert_eq!(again.status, ImportStatus::Completed);
    assert_eq!(again.counts.failed, 1);
    let imp = import::Entity::find_by_id(import_id)
        .one(&t.db)
        .await
        .unwrap();
    assert!(imp.unwrap().findings.is_some());
}

#[tokio::test]
async fn mal_tags_become_the_users_tags_and_do_not_hold_a_wrong_match_back() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let bob = common::user(&t.db).await;
    let wrong = common::show(&t.db, 7).await;
    let right = common::show(&t.db, 8).await;
    link_mal(&t.db, wrong.id, 30).await;
    let tags = TagService::new(t.db.clone());
    let mecha = tags
        .create_tag(ada.id, "mecha".into(), Some("#112233".into()))
        .await
        .unwrap();
    let file = "<myanimelist><anime><series_animedb_id>30</series_animedb_id>\
                <my_status>Watching</my_status><my_tags>mecha, 90s</my_tags></anime></myanimelist>";
    let import_id = submit(&t.db, ada.id, ImportSource::MalXml, file).await;
    let pipeline = pipeline_for(&t.db);
    pipeline.run(import_id).await.unwrap();
    let names = |media: Uuid| {
        let tags = &tags;
        async move {
            let on = tags.get_tags_for_media(ada.id, media).await.unwrap();
            on.into_iter().map(|t| t.name).collect::<Vec<_>>()
        }
    };
    assert_eq!(names(wrong.id).await, ["90s", "mecha"]);
    let mine = tags.list_tags(ada.id).await.unwrap();
    assert_eq!(mine.len(), 2, "the tag she had is the one used");
    assert!(mine.contains(&mecha));
    assert!(tags.list_tags(bob.id).await.unwrap().is_empty());

    // Imported again, nothing is added twice.
    let again = submit(&t.db, ada.id, ImportSource::MalXml, file).await;
    pipeline.run(again).await.unwrap();
    assert_eq!(names(wrong.id).await.len(), 2);
    assert_eq!(tags.list_tags(ada.id).await.unwrap().len(), 2);

    // The tags the row brought do not keep the wrong title in the library;
    // one the user put on it does.
    let title = |n| MediaId::new(Provider::Tmdb, right.kind, n);
    let moved = pipeline
        .resolve_item(import_id, 1, &title(8))
        .await
        .unwrap();
    assert_eq!(moved.previous, Some(Unapplied::Trashed));
    assert_eq!(names(right.id).await, ["90s", "mecha"]);
    let own = tags.create_tag(ada.id, "mine".into(), None).await.unwrap();
    tags.assign_tag(ada.id, right.id, own.id).await.unwrap();
    let back = pipeline
        .resolve_item(import_id, 1, &title(7))
        .await
        .unwrap();
    assert_eq!(back.previous, Some(Unapplied::Kept));
}
