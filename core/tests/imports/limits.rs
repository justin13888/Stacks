//! What an import job does when the provider stops answering part-way: which
//! rows wait, what is stored for them, and what it costs the job's attempts.
//! Split out of `imports.rs` to keep that file within its length limit.

use super::*;

/// The import job of the only import, queued for `file`.
async fn queued(
    t: &common::TestDb,
    mock: &Mock,
    file: &[u8],
    source: ImportSource,
) -> (Uuid, Uuid, JobRunner) {
    let ada = common::user(&t.db).await;
    let import_id = submit(&t.db, ada.id, source, file).await;
    let runner = JobRunner::new(JobContext::new(t.db.clone(), Arc::new(mock.clone())));
    (ada.id, import_id, runner)
}

/// Under a rate limit the job stops asking at the first refusal, every row
/// after it waits, and no run spends an attempt, whether it settled rows or
/// not. Only an outage does. When the attempts run out the import says it
/// failed, and retrying the job resumes it.
#[tokio::test]
async fn waiting_for_a_rate_limit_spends_no_attempt_and_an_outage_does() {
    let t = test_db!();
    let mock = Mock::scripted();
    let file = fixture("mal-animelist.xml");
    let (ada, import_id, runner) = queued(&t, &mock, &file, ImportSource::MalXml).await;

    // Enough for the first row (its MAL lookup and its details), then 429s.
    mock.script().budget = Some(2);
    assert_eq!(runner.run_once().await.unwrap(), 1);
    let items = rows(&t.db, import_id).await;
    use ImportOutcome::*;
    assert_eq!(
        outcomes(&items),
        [
            Matched,
            PendingRetry,
            PendingRetry,
            PendingRetry,
            PendingRetry,
            PendingRetry
        ]
    );
    assert_eq!(
        mock.script().calls,
        3,
        "nothing is asked after the first refusal"
    );
    assert_accounted(&t.db, ada, import_id).await;
    let queued = import_job(&t.db).await;
    assert_eq!(queued.status, JobStatus::Pending);
    assert_eq!(queued.attempts, 0);
    assert!(queued.run_at.to_utc() > chrono::Utc::now());

    // Still refused, for as long as the provider says: still no attempt.
    mock.script().down = Some(MetadataErrorKind::RateLimited {
        retry_after: Some(std::time::Duration::from_secs(600)),
    });
    mock.script().budget = None;
    make_due(&t.db).await;
    assert_eq!(runner.run_once().await.unwrap(), 1);
    let queued = import_job(&t.db).await;
    assert_eq!((queued.attempts, queued.status), (0, JobStatus::Pending));
    let wait = queued.run_at.to_utc() - chrono::Utc::now();
    assert!((590..=601).contains(&wait.num_seconds()), "{wait}");

    // An outage in which nothing settles is one.
    mock.set_down(Some(unavailable()));
    make_due(&t.db).await;
    assert_eq!(runner.run_once().await.unwrap(), 1);
    assert_eq!(import_job(&t.db).await.attempts, 1);

    // The last attempt is spent without progress: the job fails, and so does
    // the import, rather than sit pending saying it will retry.
    t.db.execute_unprepared("UPDATE jobs SET run_at = now(), attempts = max_attempts - 1")
        .await
        .unwrap();
    assert_eq!(runner.run_once().await.unwrap(), 1);
    let failed = import_job(&t.db).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let imp = find(&t.db, ada, import_id).await;
    assert_eq!(imp.status, ImportStatus::Failed);
    assert!(imp.error.as_deref().unwrap().contains("gave up"));
    assert!(imp.completed_at.is_some());
    assert_accounted(&t.db, ada, import_id).await;

    // Retrying the job resumes the waiting rows.
    mock.set_down(None);
    stacks_core::jobs::repo::retry_job(&t.db, failed.id)
        .await
        .unwrap();
    assert_eq!(runner.run_once().await.unwrap(), 1);
    assert_eq!(
        outcomes(&rows(&t.db, import_id).await),
        [Matched, Matched, Matched, Unmatched, Matched, Failed]
    );
    let imp = find(&t.db, ada, import_id).await;
    assert_eq!((imp.status, imp.error), (ImportStatus::Planned, None));
    assert_eq!(imp.completed_at, None, "it is no longer settled");
    assert_eq!(import_job(&t.db).await.status, JobStatus::Completed);
}

/// A run that settled a row gives back every attempt earlier runs spent, not
/// only its own, whether a rate limit or an outage stopped it.
#[tokio::test]
async fn a_run_that_settles_rows_gives_back_every_attempt() {
    let t = test_db!();
    let mock = Mock::scripted();
    let file = fixture("mal-animelist.xml");
    let (_, import_id, runner) = queued(&t, &mock, &file, ImportSource::MalXml).await;
    for (settled, down) in [(1, None), (2, Some(unavailable()))] {
        t.db.execute_unprepared("UPDATE jobs SET run_at = now(), attempts = 5")
            .await
            .unwrap();
        // One more row's lookup and details, then the failure.
        mock.script().budget = Some(2);
        mock.set_down(down);
        assert_eq!(runner.run_once().await.unwrap(), 1);
        let matched = outcomes(&rows(&t.db, import_id).await)
            .into_iter()
            .filter(|o| *o == ImportOutcome::Matched)
            .count();
        assert_eq!(matched, settled);
        let job = import_job(&t.db).await;
        assert_eq!((job.status, job.attempts), (JobStatus::Pending, 0));
    }
}

/// A row whose title is found but whose details meet the rate limit waits,
/// and no title is stored without its details: not when the row's id names
/// it, not when AniList's link does, and not when a search does.
#[tokio::test]
async fn a_rate_limit_on_the_details_stores_no_placeholder() {
    let linked = mal_rows(&[(30, "Neon Genesis Evangelion", 1)]);
    // Not linked: a lookup, then a search, then the details.
    let searched = br#"{"data": [{
        "node": {"id": 5114, "title": "Fullmetal Alchemist: Brotherhood",
                 "media_type": "tv", "num_episodes": 64,
                 "start_season": {"year": 2009, "season": "spring"}},
        "list_status": {"status": "watching", "score": 0, "num_episodes_watched": 1}
    }]}"#;
    for (answered, source, file, title) in [
        (0, ImportSource::TmdbJson, TMDB, "tmdb:movie:550"),
        (1, ImportSource::MalXml, &linked[..], "anilist:show:30"),
        (2, ImportSource::MalJson, searched, "anilist:show:5114"),
    ] {
        let t = test_db!();
        let mock = Mock::scripted();
        let (ada, import_id, runner) = queued(&t, &mock, file, source).await;
        mock.script().budget = Some(answered);
        assert_eq!(runner.run_once().await.unwrap(), 1);
        assert_eq!(mock.script().calls, answered + 1, "{title}: at its details");
        assert_eq!(
            outcomes(&rows(&t.db, import_id).await),
            [ImportOutcome::PendingRetry],
            "{title}"
        );
        let stored = media::Entity::find().all(&t.db).await.unwrap();
        assert!(stored.is_empty(), "{title}: {stored:?}");

        // Once the limit has passed the row gets the title, details and all.
        mock.script().budget = None;
        make_due(&t.db).await;
        assert_eq!(runner.run_once().await.unwrap(), 1);
        settle_and_adopt(&t.db, import_id).await;
        let entry = entry_for(&t.db, ada, title).await.expect(title);
        assert_eq!(entry.media.refresh_error, None, "{title}");
        assert_ne!(entry.media.title, title);
    }
}
