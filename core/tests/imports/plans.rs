//! What stands between an import's plan and the library: nothing changes
//! before it is adopted, it is not adopted until everything in it is settled
//! nor when the library has moved on, and one decided about is as decided
//! after. That the library ends up as the plan showed, for any library and
//! file, is in `import_rows.rs`.

use stacks_core::import_export::import::pipeline::{AdoptError, Readiness};

use super::*;

const EVA_AND_PIECE: &[(i64, &str, i32)] = &[(30, "Evangelion", 12), (21, "One Piece", 3)];

/// Every table adopting an import may write to, row by row.
pub async fn library_tables(db: &sea_orm::DatabaseConnection) -> Vec<String> {
    let mut out = Vec::new();
    for table in [
        "library_entries",
        "watch_runs",
        "plays",
        "entry_events",
        "tags",
        "entry_tags",
        "blocklist",
    ] {
        let rows = db
            .query_all_raw(sea_orm::Statement::from_string(
                sea_orm::DbBackend::Postgres,
                format!("SELECT '{table} ' || to_jsonb(t)::text AS row FROM {table} t ORDER BY 1"),
            ))
            .await
            .unwrap();
        out.extend(rows.iter().map(|r| r.try_get::<String>("", "row").unwrap()));
    }
    out
}

/// An account that has Evangelion, five episodes in, and an import of it and
/// One Piece, planned.
async fn planned(db: &sea_orm::DatabaseConnection, mock: &Mock) -> (Uuid, Uuid, media::Model) {
    let ada = common::user(db).await;
    let eva = stacks_core::media::MediaService::new(db.clone(), Arc::new(mock.clone()))
        .ensure_in_catalog(&id("anilist:show:30"))
        .await
        .unwrap();
    let episodes = (1..=5).map(|n| (1, n)).collect();
    LibraryService::new(db.clone())
        .log_plays(
            ada.id,
            &eva,
            stacks_core::library::PlayBatch::Episodes(episodes),
            None,
            PlaySource::Bulk,
            None,
        )
        .await
        .unwrap();
    let file = mal_rows(EVA_AND_PIECE);
    let import_id = submit(db, ada.id, ImportSource::MalXml, &file).await;
    let run = pipeline_for(db, mock).run(import_id).await.unwrap();
    assert_eq!(run.status, ImportStatus::Planned);
    (ada.id, import_id, eva)
}

async fn watched(db: &sea_orm::DatabaseConnection, user: Uuid, title: &str) -> Option<i64> {
    let entry = entry_for(db, user, title).await?;
    Some(entry.progress?.current_run_episodes)
}

#[tokio::test]
async fn nothing_reaches_the_library_before_the_plan_is_adopted() {
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, _) = planned(&t.db, &mock).await;
    let before = library_tables(&t.db).await;
    let use_file = Decision::Use {
        side: Side::File,
        fields: Vec::new(),
    };
    pipeline::decide(&t.db, import_id, None, &use_file)
        .await
        .unwrap();
    pipeline_for(&t.db, &mock)
        .match_by_hand(import_id, 2, &id("anilist:show:1"))
        .await
        .unwrap();
    assert_eq!(library_tables(&t.db).await, before);

    // Discarded, it never does; and it is still on record.
    pipeline::discard(&t.db, import_id).await.unwrap();
    pipeline::discard(&t.db, import_id).await.unwrap();
    let refused = pipeline::adopt(&t.db, import_id).await;
    assert!(matches!(
        refused,
        Err(AdoptError::NoPlan(ImportStatus::Discarded))
    ));
    let refused = pipeline::decide(&t.db, import_id, None, &use_file).await;
    assert!(matches!(
        refused,
        Err(DecideError::Settled(ImportStatus::Discarded))
    ));
    let again = pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
    assert_eq!(again.status, ImportStatus::Discarded);
    assert_eq!(library_tables(&t.db).await, before);
    assert_eq!(rows(&t.db, import_id).await.len(), 2);
    assert_accounted(&t.db, ada, import_id).await;
}

/// The library wins being behind the file, too, until the file is chosen;
/// the choice is stored; and adopting twice changes nothing.
#[tokio::test]
async fn a_conflict_goes_the_way_it_was_settled() {
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, _) = planned(&t.db, &mock).await;
    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(watched(&t.db, ada, "anilist:show:30").await, Some(5));
    assert_eq!(watched(&t.db, ada, "anilist:show:21").await, Some(3));
    let after = library_tables(&t.db).await;
    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(library_tables(&t.db).await, after);

    let (bob, import_id, _) = planned(&t.db, &mock).await;
    let episodes = |side| Decision::Use {
        side,
        fields: vec![PlanField::Episodes],
    };
    for decision in [episodes(Side::Library), episodes(Side::File)] {
        pipeline::decide(&t.db, import_id, Some(&[1]), &decision)
            .await
            .unwrap();
    }
    assert_eq!(
        rows(&t.db, import_id).await[0].choices,
        serde_json::json!({ "episodes": "file" })
    );
    let reset = Decision::Reset { fields: Vec::new() };
    pipeline::decide(&t.db, import_id, None, &reset)
        .await
        .unwrap();
    assert_eq!(
        rows(&t.db, import_id).await[0].choices,
        serde_json::json!({})
    );
    pipeline::decide(&t.db, import_id, None, &episodes(Side::File))
        .await
        .unwrap();
    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(watched(&t.db, bob, "anilist:show:30").await, Some(12));
}

#[tokio::test]
async fn a_library_that_moved_on_stops_the_adoption_and_is_planned_again() {
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, eva) = planned(&t.db, &mock).await;
    let library = LibraryService::new(t.db.clone());
    let score = EntryPatch {
        score: Patch::Value(70),
        ..Default::default()
    };
    library.patch(ada, eva.id, score).await.unwrap();
    let piece = catalog::find_by_ref(&t.db, &id("anilist:show:21"))
        .await
        .unwrap()
        .unwrap();
    library
        .upsert(ada, piece.id, EntryPatch::default())
        .await
        .unwrap();

    let before = library_tables(&t.db).await;
    let stopped = pipeline::adopt(&t.db, import_id).await;
    assert!(
        matches!(&stopped, Err(AdoptError::Outdated(rows)) if rows == &[1, 2]),
        "{stopped:?}"
    );
    assert_eq!(library_tables(&t.db).await, before);
    let imp = find(&t.db, ada, import_id).await;
    assert_eq!(imp.status, ImportStatus::Planned);
    let item = rows(&t.db, import_id).await.remove(0);
    let (snapshot, plan) = pipeline::plan_of(&item, MediaKind::Show, &Default::default()).unwrap();
    assert!(snapshot.refreshed);
    assert_eq!(plan.library.and_then(|l| l.score), Some(70));

    // Asked again, with nothing changed since, it goes in.
    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(watched(&t.db, ada, "anilist:show:21").await, Some(3));
}

#[tokio::test]
async fn an_import_is_adopted_only_once_every_part_of_it_is_settled() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    // Two rows of one title, one that matches two, and a field nobody knows.
    let file = String::from_utf8(mal_rows(&[
        (30, "Evangelion", 1),
        (900270, "Hellsing", 2),
        (21, "One Piece", 3),
    ]))
    .unwrap()
    .replacen("<my_score>", "<my_mood>x</my_mood><my_score>", 1);
    let import_id = submit(&t.db, ada.id, ImportSource::MalXml, file.as_bytes()).await;
    let early = pipeline::adopt(&t.db, import_id).await;
    assert!(matches!(
        early,
        Err(AdoptError::NoPlan(ImportStatus::Pending))
    ));
    let pipe = pipeline_for(&t.db, &mock);
    pipe.run(import_id).await.unwrap();
    pipe.match_by_hand(import_id, 3, &id("anilist:show:30"))
        .await
        .unwrap();

    let left = async || match pipeline::adopt(&t.db, import_id).await {
        Err(AdoptError::NotReady(left)) => left,
        other => panic!("not refused: {other:?}"),
    };
    assert_eq!(
        left().await,
        Readiness {
            undecided: vec![2],
            same_title: vec![vec![1, 3]],
            unplaced: Vec::new(),
            unacknowledged: 1,
        }
    );
    assert!(library_tables(&t.db).await.is_empty());

    let refused = pipeline::acknowledge(&t.db, import_id, Some(&[7])).await;
    assert!(matches!(refused, Err(DecideError::NoSuchFinding(7))));
    let findings = pipeline::findings(&t.db, import_id).await.unwrap().unwrap();
    let mood = findings.iter().position(|f| f.path.contains("mood"));
    let mood = i32::try_from(mood.expect("the field")).unwrap();
    pipeline::acknowledge(&t.db, import_id, Some(&[mood]))
        .await
        .unwrap();
    pipeline::decide(&t.db, import_id, None, &Decision::SetAside)
        .await
        .unwrap();
    assert_eq!(
        left().await,
        Readiness {
            same_title: vec![vec![1, 3]],
            ..Default::default()
        }
    );
    // A row that is not there takes the whole decision down with it.
    let refused = pipeline::decide(&t.db, import_id, Some(&[1, 9]), &Decision::SetAside).await;
    assert!(matches!(refused, Err(DecideError::NoSuchRow(9))));
    assert_eq!(left().await.same_title.len(), 1);
    pipeline::decide(&t.db, import_id, Some(&[1]), &Decision::SetAside)
        .await
        .unwrap();
    let choose = Decision::Reset { fields: Vec::new() };
    let refused = pipeline::decide(&t.db, import_id, Some(&[1]), &choose).await;
    assert!(matches!(
        refused,
        Err(DecideError::NotAllowed { row: 1, .. })
    ));

    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(watched(&t.db, ada.id, "anilist:show:30").await, Some(3));
    use ImportOutcome::*;
    assert_eq!(
        outcomes(&rows(&t.db, import_id).await),
        [SetAside, SetAside, Applied]
    );
    let late = pipeline::discard(&t.db, import_id).await;
    assert!(matches!(
        late,
        Err(DecideError::Settled(ImportStatus::Adopted))
    ));
}

/// Adopting writes all of the plan or none of it.
#[tokio::test]
async fn an_adoption_that_fails_part_way_leaves_the_library_as_it_was() {
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, _) = planned(&t.db, &mock).await;
    let before = library_tables(&t.db).await;
    common::break_event_log(&t.db).await;
    let failed = pipeline::adopt(&t.db, import_id).await;
    assert!(matches!(failed, Err(AdoptError::Other(_))));
    common::repair_event_log(&t.db).await;
    assert_eq!(library_tables(&t.db).await, before);
    let imp = find(&t.db, ada, import_id).await;
    assert_eq!((imp.status, imp.applied_count), (ImportStatus::Planned, 0));
    pipeline::adopt(&t.db, import_id).await.unwrap();
}

/// A title joins the library after adoption read it and before it wrote: the
/// adoption's own insert waits for that one, loses to it, and starts over,
/// finding the library changed.
#[tokio::test]
async fn a_title_added_while_adopting_stops_the_adoption() {
    use sea_orm::TransactionTrait;
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, _) = planned(&t.db, &mock).await;
    let piece = catalog::find_by_ref(&t.db, &id("anilist:show:21"))
        .await
        .unwrap()
        .unwrap();
    let other = t.second_pool().await;
    let winner = other.begin().await.unwrap();
    winner
        .execute_unprepared(&format!(
            "INSERT INTO library_entries (id, user_id, media_id, status) \
             VALUES ('{}', '{ada}', '{}', 'planning')",
            Uuid::now_v7(),
            piece.id
        ))
        .await
        .unwrap();
    let db = t.db.clone();
    let adopting = tokio::spawn(async move { pipeline::adopt(&db, import_id).await });
    common::until_blocked(&other).await;
    winner.commit().await.unwrap();
    let added = library_tables(&other).await;
    let stopped = adopting.await.unwrap();
    assert!(
        matches!(&stopped, Err(AdoptError::Outdated(rows)) if rows == &[2]),
        "{stopped:?}"
    );
    assert_eq!(library_tables(&t.db).await, added);

    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert_eq!(watched(&t.db, ada, "anilist:show:21").await, Some(3));
}

/// Two adoptions at once: the plan is applied once.
#[tokio::test]
async fn adoptions_at_the_same_time_apply_the_plan_once() {
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, import_id, _) = planned(&t.db, &mock).await;
    let (a, b) = tokio::join!(
        pipeline::adopt(&t.db, import_id),
        pipeline::adopt(&t.db, import_id)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(watched(&t.db, ada, "anilist:show:21").await, Some(3));
    assert_eq!(common::count(&t.db, "plays").await, 5 + 3);
}

/// An import the previous release left part-way, or that its job gave up on,
/// becomes a plan in which what it already applied has nothing left to do;
/// one that had finished is adopted.
#[tokio::test]
async fn imports_from_before_plans_are_carried_over() {
    use migration::MigratorTrait;
    let t = test_db!();
    let mock = Mock::scripted();
    let (ada, running, eva) = planned(&t.db, &mock).await;
    pipeline::adopt(&t.db, running).await.unwrap();
    let file = mal_rows(EVA_AND_PIECE);
    let done = submit(&t.db, ada, ImportSource::MalXml, &file).await;
    pipeline_for(&t.db, &mock).run(done).await.unwrap();
    pipeline::adopt(&t.db, done).await.unwrap();
    let failed = submit(&t.db, ada, ImportSource::MalXml, &file).await;
    pipeline_for(&t.db, &mock).run(failed).await.unwrap();

    // Down, the plan nobody adopted has failed, and its rows lose their titles.
    migration::Migrator::down(&t.db, Some(6)).await.unwrap();
    let undone = format!(
        "imports m WHERE id = '{failed}' AND status = 'failed' \
         AND error = 'the plan was not adopted' AND unmatched_count = 2 \
         AND 2 = (SELECT count(*) FROM import_items WHERE import_id = m.id \
                  AND outcome = 'unmatched' AND matched_media_id IS NULL AND confidence IS NULL)"
    );
    assert_eq!(common::count(&t.db, &undone).await, 1);

    // The failed one had skipped a title the library already had.
    t.db.execute_unprepared(&format!(
        "UPDATE imports SET status = 'running', completed_at = NULL WHERE id = '{running}'; \
         UPDATE imports SET completed_at = now(), unmatched_count = 0, skipped_count = 1 \
         WHERE id = '{failed}'; \
         UPDATE import_items SET outcome = 'pending', matched_media_id = NULL \
         WHERE import_id IN ('{running}', '{failed}') AND row_number = 2; \
         UPDATE import_items SET outcome = 'skipped' WHERE import_id = '{done}' AND row_number = 1; \
         UPDATE import_items SET outcome = 'skipped', matched_media_id = '{}' \
         WHERE import_id = '{failed}' AND row_number = 1",
        eva.id
    ))
    .await
    .unwrap();
    migration::Migrator::up(&t.db, None).await.unwrap();

    use ImportOutcome::*;
    assert_eq!(find(&t.db, ada, done).await.status, ImportStatus::Adopted);
    assert_eq!(outcomes(&rows(&t.db, done).await), [SetAside, Applied]);
    let imp = find(&t.db, ada, running).await;
    assert_eq!((imp.status, imp.matched_count), (ImportStatus::Running, 1));
    assert_eq!(outcomes(&rows(&t.db, running).await), [Matched, Pending]);
    let imp = find(&t.db, ada, failed).await;
    assert_eq!(
        (imp.status, imp.matched_count, imp.set_aside_count),
        (ImportStatus::Failed, 1, 0)
    );
    let carried = rows(&t.db, failed).await;
    assert_eq!(outcomes(&carried), [Matched, Pending]);
    assert_eq!(carried[0].matched_media_id, Some(eva.id));

    let before = library_tables(&t.db).await;
    for import_id in [running, failed] {
        let run = pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
        assert_eq!(run.status, ImportStatus::Planned);
        assert_eq!(find(&t.db, ada, import_id).await.completed_at, None);
        pipeline::adopt(&t.db, import_id).await.unwrap();
    }
    assert_eq!(library_tables(&t.db).await, before, "it was all there");
    assert!(
        entry_for(&t.db, ada, "anilist:show:30")
            .await
            .unwrap()
            .media
            .id
            == eva.id
    );
}
