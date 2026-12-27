//! New-episode detection by the `metadata_refresh` job: what it stores and
//! what it announces, to whom, for TMDB seasons and for an AniList show's
//! one synthesised season; and what a provider's rate limit leaves for the
//! deferred run. Split out of `metadata_fallback.rs` to keep that file within
//! its length limit.

use std::time::Duration;

use chrono::NaiveTime;
use stacks_core::jobs::JobError;
use stacks_core::media::anilist::NextAiring;

use super::*;

#[tokio::test]
async fn new_episodes_are_stored_and_announced_to_watchers() {
    let t = test_db!();
    let db = &t.db;
    let watcher = common::user(db).await;
    let planner = common::user(db).await;
    let mock = MockProvider::default();
    let id = MediaId::new(Provider::Tmdb, MediaKind::Show, 1399);
    mock.script()
        .seasons
        .insert(id.clone(), vec![vec![(1, days_ago(14)), (2, days_ago(7))]]);
    let row = service(db, &mock).ensure_in_catalog(&id).await.unwrap();
    let library = LibraryService::new(db.clone());
    for (user, status) in [
        (&watcher, EntryStatus::Watching),
        (&planner, EntryStatus::Planning),
    ] {
        library
            .upsert(
                user.id,
                row.id,
                EntryPatch {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    let payload = MetadataRefreshPayload {
        media_ids: vec![row.id],
        batch_size: None,
    };

    // The first scan is the baseline: season 1's two episodes are stored,
    // nothing is announced.
    let report = metadata_refresh::run(&ctx(db, &mock), payload.clone())
        .await
        .unwrap();
    assert_eq!((report.new_episodes, report.notifications), (2, 0));

    // Episode 3 airs, episode 4 is announced for next week, and a second
    // season appears with one aired episode.
    mock.script().seasons.insert(
        id.clone(),
        vec![
            vec![
                (1, days_ago(14)),
                (2, days_ago(7)),
                (3, days_ago(0)),
                (4, days_ago(-7)),
            ],
            vec![(1, days_ago(1))],
        ],
    );
    let report = metadata_refresh::run(&ctx(db, &mock), payload.clone())
        .await
        .unwrap();
    assert_eq!(report.refreshed, 1);
    // S1E3, S1E4 and S2E1 are new rows.
    assert_eq!(report.new_episodes, 3);
    // Announced: S1E3 and S2E1, to the one watcher (not the planner, and
    // not the unaired S1E4 or the already-known S1E1-2).
    assert_eq!(report.notifications, 2);
    assert_eq!(
        announced(db, watcher.id).await,
        vec!["tmdb:show:1399:1:3", "tmdb:show:1399:2:1"]
    );
    assert_eq!(catalog::episodes_of(db, row.id, 1).await.unwrap().len(), 4);

    // Running again announces nothing new.
    let report = metadata_refresh::run(&ctx(db, &mock), payload.clone())
        .await
        .unwrap();
    assert_eq!(report.notifications, 0);

    // S1E4, listed before it aired, is announced once it has.
    mock.script().seasons.get_mut(&id).unwrap()[0][3].1 = days_ago(0);
    let report = metadata_refresh::run(&ctx(db, &mock), payload.clone())
        .await
        .unwrap();
    assert_eq!(report.notifications, 1);
    assert_eq!(
        announced(db, watcher.id).await,
        vec![
            "tmdb:show:1399:1:3",
            "tmdb:show:1399:1:4",
            "tmdb:show:1399:2:1"
        ]
    );
    let report = metadata_refresh::run(&ctx(db, &mock), payload)
        .await
        .unwrap();
    assert_eq!(report.notifications, 0);
}

/// The episode ids queued as `new_episode` notifications, sorted; every one
/// must be addressed to `user`.
async fn announced(db: &sea_orm::DatabaseConnection, user: uuid::Uuid) -> Vec<String> {
    let mut ids: Vec<String> = job::Entity::find()
        .filter(job::Column::JobType.eq(JobType::Notification))
        .all(db)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|j| j.payload)
        .map(|p| {
            assert_eq!(p["user_id"], user.to_string());
            p["event"]["new_episode"]["episode_id"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    ids.sort();
    ids
}

/// A show with one watcher, its detection baselined by one refresh.
async fn watched_show(
    db: &sea_orm::DatabaseConnection,
    mock: &MockProvider,
    numeric: i32,
) -> (MediaId, media::Model, uuid::Uuid) {
    let id = MediaId::new(Provider::Tmdb, MediaKind::Show, numeric);
    let season = vec![(1, days_ago(14)), (2, days_ago(7))];
    let (row, watcher) = watched(db, mock, &id, season).await;
    (id, row, watcher)
}

/// `id`, holding the one `season`, with one watcher, its detection
/// baselined by one refresh.
async fn watched(
    db: &sea_orm::DatabaseConnection,
    mock: &MockProvider,
    id: &MediaId,
    season: Season,
) -> (media::Model, uuid::Uuid) {
    let watcher = common::user(db).await;
    mock.script().seasons.insert(id.clone(), vec![season]);
    let row = service(db, mock).ensure_in_catalog(id).await.unwrap();
    LibraryService::new(db.clone())
        .upsert(
            watcher.id,
            row.id,
            EntryPatch {
                status: Some(EntryStatus::Watching),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let report = metadata_refresh::run(
        &ctx(db, mock),
        MetadataRefreshPayload {
            media_ids: vec![row.id],
            batch_size: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(report.notifications, 0, "the baseline announces nothing");
    (row, watcher.id)
}

#[tokio::test]
async fn a_watcher_opening_the_show_does_not_hide_its_new_episode() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    let (id, row, watcher) = watched_show(db, &mock, 1400).await;

    // Episode 3 airs, and the watcher opens the show before the job runs:
    // detail, seasons and episodes all store what is new upstream and
    // refresh `fetched_at`.
    mock.script().seasons.get_mut(&id).unwrap()[0].push((3, days_ago(0)));
    let svc = service(db, &mock);
    svc.get_detail(watcher, &id).await.unwrap();
    svc.get_seasons(&id).await.unwrap();
    assert_eq!(svc.get_episodes(&id, 1).await.unwrap().episodes.len(), 3);
    assert_eq!(catalog::episodes_of(db, row.id, 1).await.unwrap().len(), 3);

    // A day later, the periodic batch (no ids) still picks the show up —
    // its snapshot is fresh, but detection is due — and announces S1E3.
    db.execute_unprepared(&format!(
        "UPDATE media SET episodes_checked_at = now() - interval '25 hours' WHERE id = '{}'",
        row.id
    ))
    .await
    .unwrap();
    let report = metadata_refresh::run(&ctx(db, &mock), MetadataRefreshPayload::default())
        .await
        .unwrap();
    assert_eq!(report.refreshed, 1);
    assert_eq!(announced(db, watcher).await, vec!["tmdb:show:1400:1:3"]);
}

#[tokio::test]
async fn a_failed_season_fetch_is_announced_by_the_next_refresh() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    let (id, row, watcher) = watched_show(db, &mock, 1401).await;
    let payload = MetadataRefreshPayload {
        media_ids: vec![row.id],
        batch_size: None,
    };

    // Episode 3 airs, but the season fetch fails: the new count is stored
    // with the title, and nothing is announced yet.
    mock.script().seasons.get_mut(&id).unwrap()[0].push((3, days_ago(0)));
    mock.script().seasons_down = Some(unavailable());
    let report = metadata_refresh::run(&ctx(db, &mock), payload.clone())
        .await
        .unwrap();
    assert_eq!((report.refreshed, report.notifications), (1, 0));
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].episode_count, Some(3));
    assert_eq!(
        seasons[0].announced_through,
        Some(2),
        "the mark did not move"
    );

    // The next refresh fetches the season again and announces it.
    mock.script().seasons_down = None;
    let report = metadata_refresh::run(&ctx(db, &mock), payload)
        .await
        .unwrap();
    assert_eq!(report.notifications, 1);
    assert_eq!(announced(db, watcher).await, vec!["tmdb:show:1401:1:3"]);
}

fn limited(secs: u64) -> MetadataErrorKind {
    MetadataErrorKind::RateLimited {
        retry_after: Some(Duration::from_secs(secs)),
    }
}

/// Run a refresh of the stalest `batch` that a rate limit defers: whether it
/// made progress, and when it comes back.
async fn deferred_refresh(
    db: &sea_orm::DatabaseConnection,
    mock: &MockProvider,
    batch: u64,
) -> (bool, Duration) {
    let payload = MetadataRefreshPayload {
        media_ids: Vec::new(),
        batch_size: Some(batch),
    };
    match metadata_refresh::run(&ctx(db, mock), payload).await {
        Err(JobError::Deferred {
            progressed,
            resume_in: Some(resume_in),
            ..
        }) => (progressed, resume_in),
        other => panic!("not deferred: {other:?}"),
    }
}

/// A season fetch the rate limit stops leaves the show unchecked and its
/// marks where they were, so the deferred run takes the show again, though
/// its details are fresh by then, and announces the episode.
#[tokio::test]
async fn a_rate_limited_season_fetch_is_announced_by_the_deferred_run() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    let (id, row, watcher) = watched_show(db, &mock, 1403).await;
    db.execute_unprepared("UPDATE media SET episodes_checked_at = now() - interval '25 hours'")
        .await
        .unwrap();
    let checked = |m: media::Model| m.episodes_checked_at;
    let before = checked(catalog::find_by_ref(db, &id).await.unwrap().unwrap());

    mock.script().seasons.get_mut(&id).unwrap()[0].push((3, days_ago(0)));
    mock.script().seasons_down = Some(limited(60));
    let (progressed, resume_in) = deferred_refresh(db, &mock, 10).await;
    assert!(progressed, "its details were stored");
    assert!(resume_in > Duration::from_secs(50), "{resume_in:?}");
    let after = catalog::find_by_ref(db, &id).await.unwrap().unwrap();
    assert_eq!((after.refresh_failures, checked(after)), (0, before));
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, Some(2));

    mock.script().seasons_down = None;
    let report = metadata_refresh::run(&ctx(db, &mock), MetadataRefreshPayload::default())
        .await
        .unwrap();
    assert_eq!((report.refreshed, report.notifications), (1, 1));
    assert_eq!(announced(db, watcher).await, vec!["tmdb:show:1403:1:3"]);
}

/// While AniList refuses, its titles keep their place at the head of the
/// queue, and TMDB's behind them are refreshed all the same, even when
/// AniList's alone would fill the batch.
#[tokio::test]
async fn a_rate_limited_provider_does_not_hold_up_the_other() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    let ids = |provider| [1, 2, 3].map(|n| MediaId::new(provider, MediaKind::Movie, n));
    let (anilist, tmdb) = (ids(Provider::AniList), ids(Provider::Tmdb));
    for id in anilist.iter().chain(&tmdb) {
        service(db, &mock).ensure_in_catalog(id).await.unwrap();
    }
    // AniList's are the most overdue.
    db.execute_unprepared(
        "UPDATE media m SET fetched_at = now() - CASE r.provider
             WHEN 'anilist' THEN interval '3 days' ELSE interval '2 days' END
         FROM media_refs r WHERE r.media_id = m.id",
    )
    .await
    .unwrap();
    let fresh = async |id: &MediaId| {
        let row = catalog::find_by_ref(db, id).await.unwrap().unwrap();
        assert_eq!(row.refresh_failures, 0, "a rate limit is not a failure");
        row.fetched_at.unwrap() > (chrono::Utc::now() - chrono::Duration::hours(1))
    };

    // A limit of hours: back in time for the next periodic refresh.
    mock.set_down(Provider::AniList, Some(limited(6 * 3600)));
    mock.script().calls = 0;
    let (progressed, resume_in) = deferred_refresh(db, &mock, 2).await;
    assert!(progressed);
    let hour = Duration::from_secs(3600);
    assert!(resume_in > hour / 2 && resume_in <= hour, "{resume_in:?}");
    assert_eq!(mock.script().calls, 3, "AniList is asked once");
    for id in &anilist {
        assert!(!fresh(id).await, "{id}");
    }
    let mut refreshed = 0;
    for id in &tmdb {
        refreshed += usize::from(fresh(id).await);
    }
    assert_eq!(refreshed, 2, "the batch went to TMDB's titles");

    // Both limited: back at the earlier of the two, with nothing done.
    mock.set_down(Provider::Tmdb, Some(limited(60)));
    let (progressed, resume_in) = deferred_refresh(db, &mock, 2).await;
    assert!(!progressed);
    assert!(resume_in <= Duration::from_secs(60), "{resume_in:?}");

    // The limits have passed: the rest is refreshed.
    mock.set_down(Provider::AniList, None);
    mock.set_down(Provider::Tmdb, None);
    let report = metadata_refresh::run(&ctx(db, &mock), MetadataRefreshPayload::default())
        .await
        .unwrap();
    assert_eq!((report.refreshed, report.failed), (4, 0));
}

#[tokio::test]
async fn a_baseline_without_season_fetches_falls_back_to_the_listed_count() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    mock.script().seasons_down = Some(unavailable());
    let (id, row, watcher) = watched_show(db, &mock, 1402).await;
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, Some(2));

    // Only the episode that aired after the baseline is announced, not the
    // back catalogue the baseline could not fetch.
    mock.script().seasons_down = None;
    mock.script().seasons.get_mut(&id).unwrap()[0].push((3, days_ago(0)));
    let report = metadata_refresh::run(
        &ctx(db, &mock),
        MetadataRefreshPayload {
            media_ids: vec![row.id],
            batch_size: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(report.notifications, 1);
    assert_eq!(announced(db, watcher).await, vec!["tmdb:show:1402:1:3"]);
}

/// Refresh just `row`.
async fn refresh(
    db: &sea_orm::DatabaseConnection,
    mock: &MockProvider,
    row: &media::Model,
) -> metadata_refresh::RefreshReport {
    let payload = MetadataRefreshPayload {
        media_ids: vec![row.id],
        batch_size: None,
    };
    metadata_refresh::run(&ctx(db, mock), payload)
        .await
        .unwrap()
}

/// The next episode to air the mock names for an AniList show: its scripted
/// season's first dated episode, airing at that date's midnight UTC.
pub(super) fn next_airing(id: &MediaId, season: &Season) -> Option<NextAiring> {
    if id.provider != Provider::AniList {
        return None;
    }
    season.iter().find_map(|(n, date)| {
        Some(NextAiring {
            episode: i32::try_from(*n).ok(),
            airing_at: Some(
                date.as_ref()?
                    .and_time(NaiveTime::MIN)
                    .and_utc()
                    .timestamp(),
            ),
        })
    })
}

#[tokio::test]
async fn a_grown_anilist_episode_count_is_announced() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    // A synthesised season: numbered episodes, none dated.
    let id = MediaId::new(Provider::AniList, MediaKind::Show, 21);
    let (row, watcher) = watched(db, &mock, &id, vec![(1, None), (2, None)]).await;
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, Some(2));
    assert_eq!(refresh(db, &mock, &row).await.notifications, 0);

    // AniList's count grows by two: both are announced, once.
    mock.script().seasons.get_mut(&id).unwrap()[0].extend([(3, None), (4, None)]);
    let report = refresh(db, &mock, &row).await;
    assert_eq!((report.new_episodes, report.notifications), (2, 2));
    assert_eq!(
        announced(db, watcher).await,
        vec!["anilist:show:21:1:3", "anilist:show:21:1:4"]
    );
    assert_eq!(refresh(db, &mock, &row).await.notifications, 0);
}

#[tokio::test]
async fn an_anilist_episode_listed_ahead_is_announced_once_it_airs() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    // AniList knows the total: episode 3 airs next week and is dated, and
    // the rest of the cour is listed undated after it.
    let id = MediaId::new(Provider::AniList, MediaKind::Show, 22);
    let season = vec![(1, None), (2, None), (3, days_ago(-7)), (4, None)];
    let (row, watcher) = watched(db, &mock, &id, season).await;
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, Some(2), "1-2 have aired");
    assert_eq!(refresh(db, &mock, &row).await.notifications, 0);

    // Episode 3 airs, and AniList dates episode 4 as the next.
    mock.script().seasons.get_mut(&id).unwrap()[0] =
        vec![(1, None), (2, None), (3, None), (4, days_ago(-7))];
    assert_eq!(refresh(db, &mock, &row).await.notifications, 1);
    assert_eq!(announced(db, watcher).await, vec!["anilist:show:22:1:3"]);
    assert_eq!(refresh(db, &mock, &row).await.notifications, 0);
}

#[tokio::test]
async fn an_anilist_baseline_without_its_season_is_retried() {
    let t = test_db!();
    let db = &t.db;
    let mock = MockProvider::default();
    // Episodes 1-4 have aired, 5 airs next week, and 6-8 are listed
    // undated after it: AniList's total runs ahead of what has aired.
    let id = MediaId::new(Provider::AniList, MediaKind::Show, 23);
    let mut season: Season = (1..=4).map(|n| (n, None)).collect();
    season.push((5, days_ago(-7)));
    season.extend((6..=8).map(|n| (n, None)));
    mock.script().seasons_down = Some(unavailable());
    let (row, watcher) = watched(db, &mock, &id, season).await;
    // The baseline could not read the season, so it was not taken: no
    // mark at the listed total, and the title is still unchecked.
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, None);
    let stored = media::Entity::find_by_id(row.id).one(db).await.unwrap();
    assert!(stored.unwrap().episodes_checked_at.is_none());

    // The next refresh takes it, announcing nothing: 1-4 have aired.
    mock.script().seasons_down = None;
    assert_eq!(refresh(db, &mock, &row).await.notifications, 0);
    let seasons = catalog::seasons_of(db, row.id).await.unwrap();
    assert_eq!(seasons[0].announced_through, Some(4));

    // Episode 5 airs and is announced, as it would not be had the failed
    // baseline marked the season through its total of 8.
    {
        let mut script = mock.script();
        let eps = &mut script.seasons.get_mut(&id).unwrap()[0];
        eps[4].1 = None;
        eps[5].1 = days_ago(-7);
    }
    assert_eq!(refresh(db, &mock, &row).await.notifications, 1);
    assert_eq!(announced(db, watcher).await, vec!["anilist:show:23:1:5"]);
}
