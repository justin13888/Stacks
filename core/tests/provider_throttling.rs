//! One limiter per provider, through the real adapter: nothing gets past it,
//! cameo's calls and Stacks' own queries share it, background calls wait out
//! refusals, and a long import against a strict, changing AniList finishes
//! without spending an attempt.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sea_orm::EntityTrait;
use serde_json::{Value, json};
use stacks_core::entity::enums::{ConflictStrategy, ImportSource, ImportStatus, JobType};
use stacks_core::entity::{job, media};
use stacks_core::import_export::import::ImportPipeline;
use stacks_core::import_export::import::pipeline::{self, Pause};
use stacks_core::jobs::handlers::metadata_refresh::{self, MetadataRefreshPayload};
use stacks_core::jobs::{JobContext, JobError, JobRunner};
use stacks_core::media::catalog;
use stacks_core::media::provider::{RateSettings, RetrySettings};
use stacks_core::media::{
    CameoProvider, DiscoverCategory, DramaRegion, MediaId, MediaKind, MetadataError,
    MetadataErrorKind, MetadataProvider, Provider, ProviderSettings,
};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const HOUR: Duration = Duration::from_secs(3600);

fn settings(server: &MockServer, rate: RateSettings) -> ProviderSettings {
    ProviderSettings {
        call_deadline: Duration::from_secs(5),
        retry: RetrySettings {
            max_retries: 0,
            ..ProviderSettings::default().retry
        },
        tmdb_rate: rate,
        anilist_rate: rate,
        tmdb_base_url: Some(server.uri()),
        anilist_base_url: Some(server.uri()),
        ..ProviderSettings::default()
    }
}

fn adapter(s: &ProviderSettings) -> CameoProvider {
    CameoProvider::new("0123456789abcdef0123456789abcdef", s).expect("adapter builds")
}

fn per_hour(max_requests: u32) -> RateSettings {
    RateSettings {
        max_requests,
        per: HOUR,
    }
}

fn anime(id: i32) -> MediaId {
    MediaId::new(Provider::AniList, MediaKind::Show, id)
}

/// AniList's answer to any of the queries an import sends, about `id`.
fn anilist_media(id: i64) -> Value {
    json!({ "data": { "Media": {
        "id": id, "idMal": id,
        "title": {"romaji": format!("Title {id}"), "english": null, "native": null},
        "description": "x", "startDate": {"year": 2020, "month": 1, "day": 1},
        "endDate": null, "coverImage": null, "bannerImage": null,
        "genres": [], "popularity": 1, "averageScore": 70,
        "episodes": 12, "duration": 24, "status": "FINISHED", "format": "TV",
        "countryOfOrigin": "JP", "isAdult": false, "season": null,
        "seasonYear": null, "studios": {"nodes": []}, "synonyms": []
    }}})
}

async fn sent(server: &MockServer) -> usize {
    server.received_requests().await.unwrap_or_default().len()
}

/// How many operations [`run`] knows.
const OPERATIONS: usize = 10;

/// Every operation of the trait, on `provider`, by number.
async fn run(p: &CameoProvider, provider: Provider, n: usize) -> Result<(), MetadataError> {
    let show = MediaId::new(provider, MediaKind::Show, 21);
    let movie = MediaId::new(provider, MediaKind::Movie, 21);
    let feed = |feed, kind| p.feed(provider, feed, kind, 1);
    match n {
        0 => p.search(provider, "x", 1).await.map(drop),
        1 => p.details(&show).await.map(drop),
        2 => p.details(&movie).await.map(drop),
        3 => p.season(&show, 1).await.map(drop),
        4 => p.recommendations(&show, 1).await.map(drop),
        5 => p.recommendations(&movie, 1).await.map(drop),
        6 => feed(DiscoverCategory::Trending, MediaKind::Show)
            .await
            .map(drop),
        7 => feed(DiscoverCategory::Popular, MediaKind::Movie)
            .await
            .map(drop),
        8 => feed(DiscoverCategory::TopRated, MediaKind::Show)
            .await
            .map(drop),
        _ if provider == Provider::Tmdb => feed(
            DiscoverCategory::RegionalDrama(DramaRegion::Korea),
            MediaKind::Show,
        )
        .await
        .map(drop),
        _ => {
            // AniList has two of its own; the first must not reach it either.
            let airing = feed(DiscoverCategory::Airing, MediaKind::Show).await;
            assert!(airing.is_err());
            p.anilist_by_mal_id(21).await.map(drop)
        }
    }
}

/// With its budget spent, no operation reaches a provider: not cameo's
/// calls, not Stacks' own queries, and not through the background handle.
#[tokio::test]
async fn no_request_bypasses_the_limiter() {
    for provider in [Provider::Tmdb, Provider::AniList] {
        for n in 0..OPERATIONS {
            let server = MockServer::start().await;
            Mock::given(any())
                .respond_with(ResponseTemplate::new(500))
                .mount(&server)
                .await;
            let p = adapter(&settings(&server, per_hour(1)));
            assert!(p.search(provider, "spends it", 1).await.is_err());
            assert_eq!(sent(&server).await, 1);

            let err = run(&p, provider, n).await.expect_err("nothing is left");
            let wait = err.retry_after().unwrap_or_default();
            assert!(wait > HOUR / 2, "{provider} operation {n}: {err}, {wait:?}");
            let job = p.background().expect("a background handle");
            let err = job.search(provider, "x", 1).await.expect_err("spent");
            assert_eq!(err.class(), "rate_limited");
            assert_eq!(sent(&server).await, 1, "{provider} operation {n}");
        }
    }
}

/// cameo's calls and Stacks' own queries spend one AniList budget, and the
/// limit an own query's answer reports holds for cameo's calls too.
#[tokio::test]
async fn cameo_and_own_queries_share_a_budget_and_what_anilist_reports() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(anilist_media(21))
                .insert_header("X-RateLimit-Limit", "3")
                .insert_header("X-RateLimit-Remaining", "1"),
        )
        .mount(&server)
        .await;
    let p = adapter(&settings(&server, per_hour(100)));
    // Stacks' own query. AniList says one request is left of three.
    p.season(&anime(21), 1).await.expect("answers");
    // cameo's takes it.
    p.anilist_by_mal_id(21).await.expect("answers");
    for refused in [
        p.anilist_by_mal_id(21).await.map(drop),
        p.season(&anime(21), 1).await.map(drop),
    ] {
        assert_eq!(refused.expect_err("spent").class(), "rate_limited");
    }
    assert_eq!(sent(&server).await, 2);
    let until = p.waiting_until(Provider::AniList).expect("it is held back");
    assert!(until > chrono::Utc::now() + chrono::Duration::minutes(50));
    assert_eq!(p.waiting_until(Provider::Tmdb), None);
}

/// A job's call goes on with the same request once a refusal has passed, for
/// cameo's calls and Stacks' own queries; a person is told at once.
#[tokio::test]
async fn background_calls_wait_out_a_refusal() {
    for own in [false, true] {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "1"))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_json(anilist_media(21)))
            .mount(&server)
            .await;
        let p = adapter(&settings(
            &server,
            RateSettings {
                max_requests: 100,
                per: Duration::from_secs(1),
            },
        ));
        let ask = |p: Arc<dyn MetadataProvider>| async move {
            if own {
                p.season(&anime(21), 1).await.map(drop)
            } else {
                p.anilist_by_mal_id(21).await.map(drop)
            }
        };
        let err = ask(Arc::new(p.clone())).await.expect_err("refused");
        let retry_after = Some(Duration::from_secs(1));
        assert_eq!(err.kind, MetadataErrorKind::RateLimited { retry_after });

        let started = Instant::now();
        ask(p.background().unwrap()).await.expect("waited out");
        assert!(started.elapsed() >= Duration::from_millis(1900));
        assert_eq!(sent(&server).await, 3);
    }
}

/// Details without AniList's extras are not the title's details to a job: it
/// comes back rather than store them.
#[tokio::test]
async fn a_background_call_does_not_give_up_the_extras_to_a_rate_limit() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(anilist_media(21)))
        .mount(&server)
        .await;
    let one = settings(&server, per_hour(1));
    adapter(&one)
        .details(&anime(21))
        .await
        .expect("best effort");
    let job = adapter(&one).background().unwrap();
    let err = job.details(&anime(21)).await.expect_err("incomplete");
    assert_eq!(err.class(), "rate_limited");
}

/// A refresh the limit stops is nothing its title did: no failure is recorded,
/// and the job comes back when the limit has passed.
#[tokio::test]
async fn a_refresh_stopped_by_a_rate_limit_is_deferred() {
    let t = test_db!();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(anilist_media(21)))
        .mount(&server)
        .await;
    let title = catalog::insert_placeholder(&t.db, &anime(21), "down")
        .await
        .unwrap();
    let ctx = JobContext {
        db: t.db.clone(),
        metadata: adapter(&settings(&server, per_hour(1)))
            .background()
            .unwrap(),
    };
    let payload = MetadataRefreshPayload {
        media_ids: vec![title.id],
        batch_size: None,
    };
    let err = metadata_refresh::handle(&ctx, payload)
        .await
        .expect_err("the details' second request has to wait");
    let JobError::Deferred {
        progressed,
        resume_in: Some(resume_in),
        ..
    } = err
    else {
        panic!("{err}");
    };
    assert!(!progressed && resume_in > HOUR / 2, "{resume_in:?}");
    let after = media::Entity::find_by_id(title.id)
        .one(&t.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after, title, "left as it was");
}

/// An AniList that counts strictly: `limit` requests in any `per`, and a
/// refusal for the rest. The limit falls, then rises, as requests come in.
struct Strict {
    per: Duration,
    seen: Mutex<(usize, VecDeque<Instant>)>,
    refused: Arc<Mutex<usize>>,
}

impl Strict {
    fn limit(total: usize) -> usize {
        match total {
            ..1200 => 30,
            1200..1800 => 15,
            _ => 60,
        }
    }
}

impl Respond for Strict {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let now = Instant::now();
        let mut seen = self.seen.lock().unwrap();
        while seen.1.front().is_some_and(|t| *t + self.per <= now) {
            seen.1.pop_front();
        }
        let limit = Self::limit(seen.0);
        if seen.1.len() >= limit {
            *self.refused.lock().unwrap() += 1;
            return ResponseTemplate::new(429)
                .insert_header("Retry-After", "1")
                .insert_header("X-RateLimit-Limit", limit.to_string());
        }
        seen.0 += 1;
        seen.1.push_back(now);
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let vars = &body["variables"];
        let id = vars["idMal"].as_i64().or(vars["id"].as_i64()).unwrap_or(0);
        ResponseTemplate::new(200)
            .set_body_json(anilist_media(id))
            .insert_header("X-RateLimit-Limit", limit.to_string())
            .insert_header("X-RateLimit-Remaining", (limit - seen.1.len()).to_string())
    }
}

fn mal_rows(n: usize) -> Vec<u8> {
    let rows: Vec<Value> = (1..=n)
        .map(|id| json!({"mal_id": id, "title": format!("Title {id}"), "status": "completed"}))
        .collect();
    serde_json::to_vec(&rows).unwrap()
}

/// A thousand rows, three requests each, against an AniList that allows 30 a
/// minute, then 15, then 60 (a minute lasting a fifth of a second here): the
/// import finishes in its first run, with every title's details, and never
/// stands still without saying so.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_import_outlasts_a_strict_changing_limit() {
    const ROWS: usize = 1000;
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let server = MockServer::start().await;
    let per = Duration::from_millis(200);
    let refused = Arc::new(Mutex::new(0));
    Mock::given(any())
        .respond_with(Strict {
            per,
            seen: Mutex::default(),
            refused: refused.clone(),
        })
        .mount(&server)
        .await;
    let provider = adapter(&settings(
        &server,
        RateSettings {
            max_requests: 30,
            per,
        },
    ));
    let import_id = pipeline::submit(
        &t.db,
        ada.id,
        ImportSource::MalJson,
        None,
        mal_rows(ROWS),
        ConflictStrategy::Skip,
        1 << 20,
    )
    .await
    .unwrap()
    .id;
    let runner = JobRunner::new(JobContext {
        db: t.db.clone(),
        metadata: Arc::new(provider.clone()),
    });

    let read = || async {
        pipeline::find_for_user(&t.db, ada.id, import_id)
            .await
            .unwrap()
            .unwrap()
    };
    // Watch as the page does, for the longest stretch without progress or a
    // stated reason.
    let watch = async {
        let (mut last, mut since) = (-1, Instant::now());
        let (mut steps, mut still) = (0, Duration::ZERO);
        loop {
            let imp = read().await;
            if imp.applied_count != last {
                steps += 1;
                (last, since) = (imp.applied_count, Instant::now());
            }
            if provider.waiting_until(Provider::AniList).is_some() {
                since = Instant::now();
            }
            still = still.max(since.elapsed());
            if imp.status == ImportStatus::Completed {
                return (steps, still);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let (ran, watched) = tokio::time::timeout(Duration::from_secs(280), async {
        futures::join!(runner.run_once(), watch)
    })
    .await
    .expect("the import finishes");
    assert_eq!(ran.unwrap(), 1, "one run");
    let (steps, still) = watched;
    assert!(steps > 50, "the count follows the rows: {steps} steps");
    // Generous, for a loaded machine: the adapter states any wait of 5 s.
    assert!(still < Duration::from_secs(20), "stood still for {still:?}");

    let imp = read().await;
    assert_eq!(
        (imp.total_count, imp.applied_count),
        (ROWS as i32, ROWS as i32)
    );
    let jobs = job::Entity::find().all(&t.db).await.unwrap();
    let import_job = jobs.iter().find(|j| j.job_type == JobType::Import).unwrap();
    assert_eq!(import_job.attempts, 1, "the run that finished it");
    let titles = media::Entity::find().all(&t.db).await.unwrap();
    assert_eq!(titles.len(), ROWS);
    assert!(
        titles
            .iter()
            .all(|m| m.fetched_at.is_some() && m.refresh_error.is_none()),
        "no placeholders"
    );
    // It learnt the limits rather than ran into them again and again.
    let refused = *refused.lock().unwrap();
    assert!(refused < 60, "{refused} refusals in 3000 requests");
}

/// A run hands its turn on, and the next one goes on where it stopped with
/// the import still dated from its first run.
#[tokio::test]
async fn an_import_takes_turns_with_other_jobs() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            let vars = &body["variables"];
            let id = vars["idMal"].as_i64().or(vars["id"].as_i64()).unwrap_or(0);
            ResponseTemplate::new(200).set_body_json(anilist_media(id))
        })
        .mount(&server)
        .await;
    let provider = adapter(&settings(&server, per_hour(1000)));
    let import_id = pipeline::submit(
        &t.db,
        ada.id,
        ImportSource::MalJson,
        None,
        mal_rows(2),
        ConflictStrategy::Skip,
        1 << 20,
    )
    .await
    .unwrap()
    .id;
    let import = ImportPipeline::new(t.db.clone(), Arc::new(provider)).with_turn(Duration::ZERO);

    let first = import.run(import_id).await.unwrap();
    assert_eq!(first.paused, Some(Pause::TurnOver));
    assert_eq!(first.paused.unwrap().resume_in(), Some(Duration::ZERO));
    assert_eq!((first.settled, first.counts.pending_retry), (1, 1));
    assert_eq!(first.status, ImportStatus::Pending);
    let before = pipeline::find_for_user(&t.db, ada.id, import_id)
        .await
        .unwrap()
        .unwrap();
    assert!(before.error.unwrap().contains("other queued jobs"));

    let second = import.run(import_id).await.unwrap();
    assert_eq!(
        (second.status, second.paused),
        (ImportStatus::Completed, None)
    );
    let after = pipeline::find_for_user(&t.db, ada.id, import_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.started_at, before.started_at);
    assert_eq!(after.error, None);
}
