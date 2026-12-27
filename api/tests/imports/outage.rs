//! An import held back by its metadata provider.

use super::{env, *};

#[tokio::test]
async fn an_import_waits_out_a_metadata_outage_row_by_row() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    env.metadata
        .set_all_down(Some(support::metadata::unavailable()));
    let mal = br#"[{"mal_id": 21, "title": "One Piece", "status": "watching",
                    "episodes_watched": 3}]"#;
    let queued: Import = upload(
        &client,
        &ada,
        &[("source", "mal_json")],
        Some(("mal.json", mal)),
    )
    .send()
    .await
    .assert_status(StatusCode::ACCEPTED)
    .json();
    work(&env).await;
    let waiting: ImportDetail = client
        .get(&format!("/api/v1/imports/{}", queued.id))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(waiting.import.status, ImportStatus::Pending);
    assert_eq!(
        (
            waiting.import.counts.total,
            waiting.import.counts.pending_retry
        ),
        (1, 1)
    );
    assert_eq!(waiting.items[0].outcome, ImportOutcome::PendingRetry);
    assert!(waiting.items[0].error.is_some());
    let source = waiting.items[0].source.as_ref().unwrap();
    assert_eq!(source.source_id.as_deref(), Some("mal:21"));
    // Nothing has settled, so there is no pace, and AniList names no limit;
    // the import itself says why it stands still.
    let progress = waiting.progress.expect("an unfinished import has progress");
    assert_eq!(progress.waiting, None);
    assert_eq!(
        (progress.rows_per_minute, progress.seconds_left),
        (None, None)
    );
    assert!(waiting.import.error.unwrap().contains("unavailable"));

    // Now AniList is up, but its limit holds the import back.
    let until = chrono::Utc::now() + chrono::Duration::minutes(3);
    env.metadata.set_limited(Provider::AniList, until);
    let read = || async {
        let request = client.get(&format!("/api/v1/imports/{}", queued.id));
        request.session(&ada).send().await.json::<ImportDetail>()
    };
    let wait = read().await.progress.unwrap().waiting.expect("it waits");
    assert_eq!(wait.provider, MetadataSource::Anilist);
    assert_eq!(wait.until, api::temporal::timestamp(until));

    // Six rows settled in the last two minutes, and one left.
    env.db
        .db
        .execute_unprepared(&format!(
            "UPDATE imports SET started_at = now() - interval '2 minutes';
             INSERT INTO import_items (import_id, row_number, raw, outcome)
             SELECT '{}', n, '{{}}', 'unmatched' FROM generate_series(2, 7) n",
            queued.id
        ))
        .await
        .unwrap();
    let progress = read().await.progress.unwrap();
    let pace = progress.rows_per_minute.expect("a pace");
    assert!((2.5..=3.0).contains(&pace), "{pace}");
    assert!((20..=24).contains(&progress.seconds_left.unwrap()));

    // Done: nothing to wait for.
    env.db
        .db
        .execute_unprepared("UPDATE imports SET status = 'completed'")
        .await
        .unwrap();
    assert_eq!(read().await.progress, None);
    client.assert_conformance();
}
