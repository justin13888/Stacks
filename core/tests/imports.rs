//! Third-party imports against PostgreSQL 18 with a scripted metadata
//! provider: submitting, matching (by id, by AniList's MAL link, by title
//! search), matching a row by hand, and surviving a metadata outage. What a
//! plan is, and adopting it, are in `imports/plans.rs`; what a parser reads
//! and what a matched row becomes are in `import_rows.rs`.

mod common;
#[path = "imports/limits.rs"]
mod limits;
#[path = "imports/plans.rs"]
mod plans;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use stacks_core::entity::enums::{
    DatePrecision, EntryStatus, ImportOutcome, ImportSource, ImportStatus, JobStatus, MatchMethod,
    PlaySource, RefProvider,
};
use stacks_core::entity::{import, import_item, job, media};
use stacks_core::import_export::ImportExportError;
use stacks_core::import_export::import::ImportPipeline;
use stacks_core::import_export::import::matching::{self, Candidate};
use stacks_core::import_export::import::pipeline::{self, DecideError, Decision};
use stacks_core::import_export::import::plan::{PlanField, Side};
use stacks_core::jobs::{JobContext, JobRunner};
use stacks_core::library::{EntryPatch, LibraryService};
use stacks_core::media::catalog::{self, MediaSnapshot};
use stacks_core::media::models::{Freshness, MediaDetails, MediaWithUserState};
use stacks_core::media::provider::MetadataFuture;
use stacks_core::media::{
    DiscoverCategory, MediaId, MediaKind, MetadataError, MetadataErrorKind, MetadataPage,
    MetadataProvider, Operation, Provider, SeasonDetails, TitleDetails, UnavailableCause,
};
use stacks_core::patch::Patch;
use uuid::Uuid;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/import_export");

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{FIXTURES}/{name}")).expect("fixture exists")
}

const TMDB: &[u8] = br#"[{"tmdb_id": 550, "title": "Fight Club", "media_type": "movie"}]"#;

// ------------------------------------------------------------------ the mock

/// A known title: its name, year and episode count.
type Known = (&'static str, i32, Option<i32>);

#[derive(Default)]
struct Script {
    titles: HashMap<MediaId, Known>,
    /// AniList's `idMal` links.
    mal: HashMap<i64, MediaId>,
    /// What a search for each query returns.
    searches: HashMap<String, Vec<MediaId>>,
    /// Queries whose search the provider rejects outright.
    broken: HashSet<String>,
    /// Every call fails with this, while set, once `budget` has run out.
    down: Option<MetadataErrorKind>,
    /// When set, this many more calls answer; every one after fails with
    /// `down`, or else is rate-limited.
    budget: Option<usize>,
    /// Every call the provider was asked to make.
    calls: usize,
    /// A MAL lookup of this id says it has begun (`entered`), then waits
    /// for `release`.
    gate: Option<(i64, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

#[derive(Default, Clone)]
struct Mock(Arc<Mutex<Script>>);

fn id(raw: &str) -> MediaId {
    MediaId::parse(raw).expect("a fixture id")
}

impl Mock {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.0.lock().expect("script lock")
    }

    /// The titles the fixtures name, as AniList and TMDB know them.
    fn scripted() -> Self {
        let m = Self::default();
        {
            let mut s = m.script();
            for (raw, known) in [
                (
                    "anilist:show:30",
                    ("Neon Genesis Evangelion", 1995, Some(26)),
                ),
                ("anilist:show:21", ("One Piece", 1999, None)),
                (
                    "anilist:show:5114",
                    ("Fullmetal Alchemist: Brotherhood", 2009, Some(64)),
                ),
                ("anilist:show:121", ("Fullmetal Alchemist", 2003, Some(51))),
                ("anilist:show:270", ("Hellsing", 2001, Some(13))),
                ("anilist:show:777", ("Hellsing", 2006, Some(10))),
                ("anilist:show:1", ("Cowboy Bebop", 1998, Some(26))),
                ("tmdb:movie:550", ("Fight Club", 1999, None)),
                ("tmdb:movie:13", ("Forrest Gump", 1994, None)),
                ("tmdb:show:1396", ("Breaking Bad", 2008, Some(62))),
                ("tmdb:show:64010", ("Reply 1988", 2015, Some(20))),
            ] {
                s.titles.insert(id(raw), known);
            }
            for (mal, raw) in [
                (30, "anilist:show:30"),
                (21, "anilist:show:21"),
                (1, "anilist:show:1"),
            ] {
                s.mal.insert(mal, id(raw));
            }
            s.searches.insert(
                "Fullmetal Alchemist: Brotherhood".into(),
                vec![id("anilist:show:5114"), id("anilist:show:121")],
            );
            s.searches.insert(
                "Hellsing".into(),
                vec![id("anilist:show:270"), id("anilist:show:777")],
            );
            s.broken.insert("Upstream Breaks On This".into());
        }
        m
    }

    fn set_down(&self, kind: Option<MetadataErrorKind>) {
        self.script().down = kind;
    }

    fn check(&self, provider: Provider, op: Operation) -> Result<(), MetadataError> {
        let mut s = self.script();
        s.calls += 1;
        if let Some(left) = s.budget {
            if left == 0 {
                let limited = MetadataErrorKind::RateLimited { retry_after: None };
                let kind = s.down.clone().unwrap_or(limited);
                return Err(MetadataError::new(provider, op, kind));
            }
            s.budget = Some(left - 1);
            return Ok(());
        }
        match &s.down {
            Some(kind) => Err(MetadataError::new(provider, op, kind.clone())),
            None => Ok(()),
        }
    }

    fn item(id: &MediaId, (name, year, _): Known) -> MediaWithUserState {
        let mut snap = MediaSnapshot::placeholder(id);
        snap.title = name.to_owned();
        let mut item = MediaWithUserState::from_snapshot(
            &stacks_core::entity::media::Model {
                id: Uuid::nil(),
                kind: id.kind,
                format: None,
                category: stacks_core::entity::enums::Category::Anime,
                title: name.to_owned(),
                original_title: None,
                romaji_title: None,
                alt_titles: serde_json::json!([]),
                overview: None,
                poster_url: None,
                backdrop_url: None,
                start_date: NaiveDate::from_ymd_opt(year, 1, 1),
                end_date: None,
                status: None,
                runtime_minutes: None,
                genres: Vec::new(),
                origin_countries: Vec::new(),
                original_language: None,
                season_count: None,
                episode_count: None,
                raw: None,
                fetched_at: None,
                refresh_error: None,
                refresh_failures: 0,
                episodes_checked_at: None,
                created_at: chrono::Utc::now().into(),
                updated_at: chrono::Utc::now().into(),
            },
            id,
        );
        item.year = Some(year);
        item.poster_url = Some(format!("https://img.example.test/{id}.jpg"));
        item
    }
}

fn unavailable() -> MetadataErrorKind {
    MetadataErrorKind::Unavailable(UnavailableCause::Status(503))
}

impl MetadataProvider for Mock {
    fn search<'a>(
        &'a self,
        provider: Provider,
        query: &'a str,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async move {
            self.check(provider, Operation::Search)?;
            let s = self.script();
            if s.broken.contains(query) {
                return Err(MetadataError::new(
                    provider,
                    Operation::Search,
                    MetadataErrorKind::Misconfigured("HTTP 400".into()),
                ));
            }
            let items = s
                .searches
                .get(query)
                .into_iter()
                .flatten()
                .filter(|id| id.provider == provider)
                .map(|id| Self::item(id, s.titles[id]))
                .collect();
            Ok(MetadataPage {
                items,
                page: 1,
                has_next: false,
                unavailable: Vec::new(),
            })
        })
    }

    fn details<'a>(&'a self, id: &'a MediaId) -> MetadataFuture<'a, TitleDetails> {
        Box::pin(async move {
            self.check(id.provider, Operation::Details)?;
            let Some(known) = self.script().titles.get(id).copied() else {
                return Err(MetadataError::new(
                    id.provider,
                    Operation::Details,
                    MetadataErrorKind::NotFound,
                ));
            };
            let mut snapshot = MediaSnapshot::placeholder(id);
            snapshot.title = known.0.to_owned();
            snapshot.start_date = NaiveDate::from_ymd_opt(known.1, 1, 1);
            snapshot.episode_count = known.2;
            Ok(TitleDetails {
                detail: MediaDetails {
                    media: Self::item(id, known),
                    format: None,
                    tagline: None,
                    runtime_minutes: None,
                    status: None,
                    homepage: None,
                    imdb_id: None,
                    number_of_seasons: None,
                    in_production: None,
                    freshness: Freshness::live(),
                },
                snapshot,
                seasons: Vec::new(),
            })
        })
    }

    fn season<'a>(&'a self, id: &'a MediaId, _season: u32) -> MetadataFuture<'a, SeasonDetails> {
        Box::pin(async move {
            Err(MetadataError::new(
                id.provider,
                Operation::Season,
                MetadataErrorKind::Unsupported,
            ))
        })
    }

    fn recommendations<'a>(
        &'a self,
        id: &'a MediaId,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async move {
            Err(MetadataError::new(
                id.provider,
                Operation::Recommendations,
                MetadataErrorKind::Unsupported,
            ))
        })
    }

    fn feed<'a>(
        &'a self,
        provider: Provider,
        _feed: DiscoverCategory,
        _kind: MediaKind,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async move {
            Err(MetadataError::new(
                provider,
                Operation::Feed,
                MetadataErrorKind::Unsupported,
            ))
        })
    }

    fn anilist_by_mal_id(&self, mal_id: i64) -> MetadataFuture<'_, MediaId> {
        Box::pin(async move {
            let gate = self
                .script()
                .gate
                .clone()
                .filter(|(gated, _, _)| *gated == mal_id);
            if let Some((_, entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            self.check(Provider::AniList, Operation::Extras)?;
            self.script().mal.get(&mal_id).cloned().ok_or_else(|| {
                MetadataError::new(
                    Provider::AniList,
                    Operation::Extras,
                    MetadataErrorKind::NotFound,
                )
            })
        })
    }
}

// ------------------------------------------------------------------ helpers

async fn submit(
    db: &sea_orm::DatabaseConnection,
    user: Uuid,
    source: ImportSource,
    file: &[u8],
) -> Uuid {
    pipeline::submit(db, user, source, None, file.to_vec(), 1 << 20)
        .await
        .expect("the upload is accepted")
        .id
}

fn pipeline_for(db: &sea_orm::DatabaseConnection, mock: &Mock) -> ImportPipeline {
    ImportPipeline::new(db.clone(), Arc::new(mock.clone()))
}

async fn rows(db: &sea_orm::DatabaseConnection, import_id: Uuid) -> Vec<import_item::Model> {
    pipeline::items(db, import_id).await.unwrap()
}

fn outcomes(rows: &[import_item::Model]) -> Vec<ImportOutcome> {
    rows.iter().map(|r| r.outcome).collect()
}

async fn entry_for(
    db: &sea_orm::DatabaseConnection,
    user: Uuid,
    raw: &str,
) -> Option<stacks_core::library::EntryView> {
    let m = catalog::find_by_ref(db, &id(raw)).await.unwrap()?;
    LibraryService::new(db.clone())
        .get(user, m.id)
        .await
        .unwrap()
}

/// Set aside what has no title, acknowledge what was not expected, and adopt.
async fn settle_and_adopt(db: &sea_orm::DatabaseConnection, import_id: Uuid) {
    pipeline::decide(db, import_id, None, &Decision::SetAside)
        .await
        .unwrap();
    pipeline::acknowledge(db, import_id, None).await.unwrap();
    pipeline::adopt(db, import_id).await.unwrap();
}

/// `total` is the sum of the counts and the waiting rows, on the import row
/// and in its rows.
async fn assert_accounted(db: &sea_orm::DatabaseConnection, user: Uuid, import_id: Uuid) {
    let imp = pipeline::find_for_user(db, user, import_id)
        .await
        .unwrap()
        .unwrap();
    let rows = rows(db, import_id).await;
    let waiting = rows
        .iter()
        .filter(|r| {
            matches!(
                r.outcome,
                ImportOutcome::Pending | ImportOutcome::PendingRetry
            )
        })
        .count() as i32;
    assert_eq!(imp.total_count, rows.len() as i32);
    assert_eq!(
        imp.total_count,
        imp.matched_count
            + imp.applied_count
            + imp.set_aside_count
            + imp.unmatched_count
            + imp.failed_count
            + waiting
    );
    for r in rows.iter().filter(|r| r.outcome == ImportOutcome::Failed) {
        assert!(
            r.error.is_some(),
            "failed row {} has no reason",
            r.row_number
        );
    }
}

// ------------------------------------------------------------------ submission

#[tokio::test]
async fn an_unreadable_file_is_refused_before_anything_is_stored() {
    let t = test_db!();
    let user = common::user(&t.db).await;
    let refused = pipeline::submit(
        &t.db,
        user.id,
        ImportSource::MalXml,
        Some("export.json".into()),
        TMDB.to_vec(),
        1024,
    )
    .await;
    assert!(matches!(refused, Err(ImportExportError::ParseError(_))));
    assert_eq!(common::count(&t.db, "imports").await, 0);
    assert_eq!(common::count(&t.db, "jobs").await, 0);

    let too_big = pipeline::submit(
        &t.db,
        user.id,
        ImportSource::TmdbJson,
        None,
        TMDB.to_vec(),
        8,
    )
    .await;
    assert!(matches!(too_big, Err(ImportExportError::TooLarge { .. })));

    submit(&t.db, user.id, ImportSource::TmdbJson, TMDB).await;
    assert_eq!(common::count(&t.db, "imports").await, 1);
    assert_eq!(common::count(&t.db, "jobs").await, 1);
}

#[tokio::test]
async fn listings_page_newest_first_without_the_files() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let eve = common::user(&t.db).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let row = pipeline::submit(
            &t.db,
            ada.id,
            ImportSource::TmdbJson,
            None,
            TMDB.to_vec(),
            1024,
        )
        .await
        .unwrap();
        assert!(row.original_file.is_some(), "the file is kept");
        ids.push(row.id);
    }
    ids.reverse();

    let first = pipeline::list_for_user(&t.db, ada.id, None, 2)
        .await
        .unwrap();
    assert_eq!(first.iter().map(|i| i.id).collect::<Vec<_>>(), ids[..2]);
    assert!(first.iter().all(|i| i.original_file.is_none()));
    assert!(first.iter().all(|i| i.original_size == TMDB.len() as i64));
    let rest = pipeline::list_for_user(&t.db, ada.id, Some(ids[1]), 2)
        .await
        .unwrap();
    assert_eq!(rest.iter().map(|i| i.id).collect::<Vec<_>>(), ids[2..]);
    assert!(
        pipeline::list_for_user(&t.db, eve.id, None, 10)
            .await
            .unwrap()
            .is_empty()
    );

    let one = pipeline::find_for_user(&t.db, ada.id, ids[0])
        .await
        .unwrap()
        .expect("ada's import");
    assert!(one.original_file.is_none());
    assert!(one.acknowledged.is_empty());
    assert!(
        pipeline::find_for_user(&t.db, eve.id, ids[0])
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        pipeline::find_item(&t.db, ids[0], 1)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        pipeline::items_with_matches(&t.db, ids[0])
            .await
            .unwrap()
            .is_empty()
    );
}

// ------------------------------------------------------------------ matching

#[tokio::test]
async fn a_mal_export_matches_by_link_and_title_and_keeps_the_rest() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    let import_id = submit(
        &t.db,
        ada.id,
        ImportSource::MalXml,
        &fixture("mal-animelist.xml"),
    )
    .await;
    let report = pipeline_for(&t.db, &mock)
        .run(import_id)
        .await
        .unwrap()
        .counts;
    assert_eq!(
        (
            report.total,
            report.matched,
            report.unmatched,
            report.failed,
            report.pending_retry
        ),
        (6, 4, 1, 1, 0)
    );
    let items = rows(&t.db, import_id).await;
    use ImportOutcome::*;
    assert_eq!(
        outcomes(&items),
        [Matched, Matched, Matched, Unmatched, Matched, Failed]
    );
    assert_accounted(&t.db, ada.id, import_id).await;
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(
        (imp.status, imp.completed_at),
        (ImportStatus::Planned, None)
    );
    assert_eq!(items[0].matched_by, Some(MatchMethod::MalLink));
    assert_eq!(items[0].confidence, Some(1.0));
    // A search is a judgement, not AniList's link, so its MAL id is not
    // written to the catalog every account matches through.
    assert_eq!(items[2].matched_by, Some(MatchMethod::Title));
    assert!(items[2].confidence.unwrap() >= 0.88);
    assert_eq!(
        catalog::find_by_external(&t.db, RefProvider::Mal, "5114")
            .await
            .unwrap()
            .map(|m| m.id),
        None
    );

    // Hellsing is two titles of the same name: unmatched, with both.
    let hellsing = &items[3];
    assert_eq!(hellsing.matched_media_id, None);
    let candidates: Vec<Candidate> =
        serde_json::from_value(hellsing.candidates.clone().unwrap()).unwrap();
    let refs: Vec<&str> = candidates.iter().map(|c| c.reference.as_str()).collect();
    assert_eq!(refs.len(), 2);
    assert!(refs.contains(&"anilist:show:270") && refs.contains(&"anilist:show:777"));

    // The provider refused the last row's search: failed, with the reason.
    assert!(items[5].error.as_deref().unwrap().contains("rejected"));

    // Hellsing is matched by hand; a title that does not exist, and a row
    // that is not there, are refused.
    let pipe = pipeline_for(&t.db, &mock);
    pipe.match_by_hand(import_id, 4, &id("anilist:show:270"))
        .await
        .unwrap();
    let by_hand = rows(&t.db, import_id).await.remove(3);
    assert_eq!(
        (by_hand.outcome, by_hand.confidence, by_hand.matched_by),
        (Matched, Some(1.0), Some(MatchMethod::Hand))
    );
    assert_eq!(by_hand.candidates, hellsing.candidates, "still offered");
    assert!(matches!(
        pipe.match_by_hand(import_id, 6, &id("anilist:show:999"))
            .await,
        Err(DecideError::TitleNotFound(_))
    ));
    assert!(matches!(
        pipe.match_by_hand(import_id, 60, &id("anilist:show:270"))
            .await,
        Err(DecideError::NoSuchRow(60))
    ));
    assert_eq!(
        catalog::find_by_external(&t.db, RefProvider::Mal, "270")
            .await
            .unwrap()
            .map(|m| m.id),
        None,
        "a match by hand is not written to the shared catalog"
    );
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!((imp.matched_count, imp.unmatched_count), (5, 0));

    settle_and_adopt(&t.db, import_id).await;
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(
        (imp.applied_count, imp.set_aside_count, imp.matched_count),
        (5, 1, 0)
    );
    assert_accounted(&t.db, ada.id, import_id).await;
    let library = LibraryService::new(t.db.clone());

    // Evangelion, with everything MAL said.
    let eva = entry_for(&t.db, ada.id, "anilist:show:30").await.unwrap();
    assert_eq!(eva.entry.status, EntryStatus::Completed);
    assert_eq!(eva.entry.score, Some(100));
    assert_eq!(
        eva.entry.notes.as_deref(),
        Some("Watched the Rebuilds after.")
    );
    let p = eva.progress.unwrap();
    assert_eq!(
        (p.run_count, p.current_run_episodes),
        (2, 26),
        "a rewatch is a run"
    );
    let runs = library.runs(ada.id, eva.media.id).await.unwrap();
    assert_eq!(runs[0].started_on, NaiveDate::from_ymd_opt(2024, 1, 5));
    assert_eq!(runs[0].completed_on, NaiveDate::from_ymd_opt(2024, 2, 11));
    assert_eq!(runs[1].started_on, None, "no date is invented");
    let plays = library.plays(ada.id, eva.media.id).await.unwrap();
    assert!(
        plays
            .iter()
            .all(|p| p.source == PlaySource::Import && p.import_id == Some(import_id))
    );

    // One Piece: watching, twelve episodes, a month-precision start.
    let op = entry_for(&t.db, ada.id, "anilist:show:21").await.unwrap();
    assert_eq!(op.entry.status, EntryStatus::Watching);
    assert_eq!(op.entry.score, None);
    assert_eq!(op.progress.unwrap().current_run_episodes, 12);
    let runs = library.runs(ada.id, op.media.id).await.unwrap();
    assert_eq!(runs[0].started_precision, Some(DatePrecision::Month));

    let fmab = entry_for(&t.db, ada.id, "anilist:show:5114").await.unwrap();
    assert_eq!(fmab.progress.unwrap().current_run_episodes, 64);
    let hellsing = entry_for(&t.db, ada.id, "anilist:show:270").await.unwrap();
    assert_eq!(hellsing.entry.status, EntryStatus::Dropped);
    assert_eq!(hellsing.entry.score, Some(60));
    assert_eq!(hellsing.progress.unwrap().current_run_episodes, 4);

    // Cowboy Bebop is planned: an entry, no run, no plays.
    let bebop = entry_for(&t.db, ada.id, "anilist:show:1").await.unwrap();
    assert_eq!(bebop.entry.status, EntryStatus::Planning);
    assert_eq!(bebop.progress.unwrap().run_count, 0);

    // Every change is in the event log.
    let history = library.history(ada.id, None, None, 1000).await.unwrap();
    assert!(history.items.len() > 100);

    // The same file again: every title is found by its MAL id now (Hellsing
    // and FMA:B by Ada's own earlier matches), and nothing is logged twice.
    let plays_before = common::count(&t.db, "plays").await;
    let again = submit(
        &t.db,
        ada.id,
        ImportSource::MalXml,
        &fixture("mal-animelist.xml"),
    )
    .await;
    let report = pipeline_for(&t.db, &mock).run(again).await.unwrap().counts;
    assert_eq!((report.matched, report.unmatched, report.failed), (5, 0, 1));
    let again_rows = rows(&t.db, again).await;
    assert_eq!(again_rows[0].matched_by, Some(MatchMethod::CatalogLink));
    assert_eq!(again_rows[3].matched_by, Some(MatchMethod::EarlierImport));
    assert_eq!(again_rows[3].matched_media_id, Some(hellsing.media.id));
    assert_eq!(again_rows[3].confidence, Some(1.0));
    assert_eq!(again_rows[2].confidence, items[2].confidence);
    settle_and_adopt(&t.db, again).await;
    assert_eq!(common::count(&t.db, "plays").await, plays_before);

    // Bob imports the same file: Ada's choices are hers. Hellsing is
    // ambiguous for him as it was for her.
    let bob = common::user(&t.db).await;
    let his = submit(
        &t.db,
        bob.id,
        ImportSource::MalXml,
        &fixture("mal-animelist.xml"),
    )
    .await;
    pipeline_for(&t.db, &mock).run(his).await.unwrap();
    let his_rows = rows(&t.db, his).await;
    assert_eq!(his_rows[3].outcome, ImportOutcome::Unmatched);
    assert!(entry_for(&t.db, bob.id, "anilist:show:270").await.is_none());
}

/// A MAL XML export of `(MAL id, title, episodes watched)` rows, watching,
/// with no episode count and no dates.
fn mal_rows(rows: &[(i64, &str, i32)]) -> Vec<u8> {
    let anime: String = rows
        .iter()
        .map(|(mal, title, watched)| {
            format!(
                "<anime><series_animedb_id>{mal}</series_animedb_id>\
                 <series_title><![CDATA[{title}]]></series_title>\
                 <series_type>TV</series_type><series_episodes>0</series_episodes>\
                 <my_watched_episodes>{watched}</my_watched_episodes>\
                 <my_start_date>0000-00-00</my_start_date>\
                 <my_finish_date>0000-00-00</my_finish_date>\
                 <my_score>0</my_score><my_status>Watching</my_status>\
                 <my_times_watched>0</my_times_watched>\
                 <my_rewatching>0</my_rewatching></anime>"
            )
        })
        .collect();
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" ?><myanimelist>{anime}</myanimelist>")
        .into_bytes()
}

/// A match the search is not sure of keeps what it was chosen from, and can
/// be matched to another title, or set aside and taken back, before anything
/// reaches the library.
#[tokio::test]
async fn a_low_confidence_match_can_be_corrected_and_an_unmatched_row_set_aside() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    // Neither MAL id is linked: both rows go to the title search.
    let file = mal_rows(&[
        (905114, "Fullmetal Alchemist: Brotherhood", 3),
        (900270, "Hellsing", 2),
    ]);
    let import_id = submit(&t.db, ada.id, ImportSource::MalXml, &file).await;
    let pipe = pipeline_for(&t.db, &mock);
    pipe.run(import_id).await.unwrap();
    let items = rows(&t.db, import_id).await;
    use ImportOutcome::*;
    assert_eq!(outcomes(&items), [Matched, Unmatched]);

    // The episode count is unknown, so the match is under review: it keeps
    // what it was chosen from, posters included.
    let confidence = items[0].confidence.unwrap();
    assert!((matching::AUTO_MATCH..matching::REVIEW_BELOW).contains(&confidence));
    let kept = matching::stored_candidates(items[0].candidates.clone());
    assert_eq!(
        kept.iter()
            .map(|c| c.reference.as_str())
            .collect::<Vec<_>>(),
        ["anilist:show:5114", "anilist:show:121"]
    );
    assert_eq!(
        kept[0].poster_url.as_deref(),
        Some("https://img.example.test/anilist:show:5114.jpg")
    );
    let unmatched = matching::stored_candidates(items[1].candidates.clone());
    assert!(unmatched.iter().all(|c| c.poster_url.is_some()));

    // Matched to the 2003 series instead, which drops what was chosen for
    // the other title.
    let notes = Decision::Use {
        side: Side::Library,
        fields: vec![PlanField::Episodes],
    };
    pipeline::decide(&t.db, import_id, Some(&[1]), &notes)
        .await
        .unwrap();
    pipe.match_by_hand(import_id, 1, &id("anilist:show:5114"))
        .await
        .unwrap();
    assert_eq!(
        rows(&t.db, import_id).await[0].choices,
        serde_json::json!({ "episodes": "library" }),
        "the same title keeps them"
    );
    pipe.match_by_hand(import_id, 1, &id("anilist:show:121"))
        .await
        .unwrap();
    let moved = rows(&t.db, import_id).await.remove(0);
    assert_eq!(moved.choices, serde_json::json!({}));
    assert_eq!(matching::stored_candidates(moved.candidates), kept);

    // Hellsing is set aside, its candidates kept, and the counts move with
    // it; then taken back, set aside again, and matched after all.
    let set_aside = async |rows: Option<&[i32]>| {
        pipeline::decide(&t.db, import_id, rows, &Decision::SetAside)
            .await
            .unwrap();
    };
    set_aside(None).await;
    let items = rows(&t.db, import_id).await;
    assert_eq!(outcomes(&items), [Matched, SetAside]);
    assert_eq!(
        matching::stored_candidates(items[1].candidates.clone()),
        unmatched
    );
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!((imp.set_aside_count, imp.unmatched_count), (1, 0));
    pipeline::decide(&t.db, import_id, Some(&[2]), &Decision::Include)
        .await
        .unwrap();
    assert_eq!(
        outcomes(&rows(&t.db, import_id).await),
        [Matched, Unmatched]
    );
    set_aside(Some(&[2])).await;
    pipe.match_by_hand(import_id, 2, &id("anilist:show:270"))
        .await
        .unwrap();
    assert_accounted(&t.db, ada.id, import_id).await;

    pipeline::adopt(&t.db, import_id).await.unwrap();
    for (title, watched) in [("anilist:show:121", 3), ("anilist:show:270", 2)] {
        let entry = entry_for(&t.db, ada.id, title).await.unwrap();
        assert_eq!(entry.progress.unwrap().current_run_episodes, watched);
    }
    assert!(
        entry_for(&t.db, ada.id, "anilist:show:5114")
            .await
            .is_none()
    );
}

#[tokio::test]
async fn the_mal_api_export_matches_and_counts_a_rewatch_in_progress() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    let import_id = submit(
        &t.db,
        ada.id,
        ImportSource::MalJson,
        &fixture("mal-animelist.json"),
    )
    .await;
    let report = pipeline_for(&t.db, &mock)
        .run(import_id)
        .await
        .unwrap()
        .counts;
    assert_eq!((report.total, report.matched, report.unmatched), (4, 4, 0));
    settle_and_adopt(&t.db, import_id).await;
    assert_accounted(&t.db, ada.id, import_id).await;
    // The API export gives the year, which tells the two Hellsings apart.
    let hellsing = entry_for(&t.db, ada.id, "anilist:show:270").await.unwrap();
    assert_eq!(hellsing.entry.status, EntryStatus::Dropped);
    assert!(entry_for(&t.db, ada.id, "anilist:show:777").await.is_none());
    // One completed rewatch and one under way: three runs.
    let eva = entry_for(&t.db, ada.id, "anilist:show:30").await.unwrap();
    assert_eq!(eva.progress.unwrap().run_count, 3);
    let fmab = entry_for(&t.db, ada.id, "anilist:show:5114").await.unwrap();
    assert_eq!(fmab.entry.status, EntryStatus::Paused);
    assert_eq!(fmab.progress.unwrap().current_run_episodes, 20);
}

#[tokio::test]
async fn each_tmdb_shape_imports() {
    let t = test_db!();
    let mock = Mock::scripted();
    for (file, matched, unmatched) in [
        ("tmdb-account.json", 4, 0),
        ("tmdb-rated-page.json", 2, 0),
        ("tmdb-loose.json", 2, 1),
    ] {
        let ada = common::user(&t.db).await;
        let import_id = submit(&t.db, ada.id, ImportSource::TmdbJson, &fixture(file)).await;
        let report = pipeline_for(&t.db, &mock)
            .run(import_id)
            .await
            .unwrap()
            .counts;
        assert_eq!(
            (report.matched, report.unmatched),
            (matched, unmatched),
            "{file}"
        );
        settle_and_adopt(&t.db, import_id).await;
        assert_accounted(&t.db, ada.id, import_id).await;
        let fight_club = entry_for(&t.db, ada.id, "tmdb:movie:550").await.unwrap();
        assert_eq!(fight_club.entry.status, EntryStatus::Completed, "{file}");
        // A rated movie is a watched one.
        assert_eq!(fight_club.progress.unwrap().play_count, 1, "{file}");
        if file == "tmdb-account.json" {
            assert!(fight_club.entry.favourite);
            assert_eq!(fight_club.entry.score, Some(95));
            let reply = entry_for(&t.db, ada.id, "tmdb:show:64010").await.unwrap();
            assert_eq!(reply.entry.status, EntryStatus::Planning);
        }
    }
}

// ------------------------------------------------------------------ outages

/// AniList is down for the whole first run: every row waits, none is lost,
/// the job backs off, and once AniList is back the same job finishes it.
#[tokio::test]
async fn an_import_during_an_outage_completes_later_without_losing_rows() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    let import_id = submit(
        &t.db,
        ada.id,
        ImportSource::MalXml,
        &fixture("mal-animelist.xml"),
    )
    .await;
    let runner = JobRunner::new(JobContext::new(t.db.clone(), Arc::new(mock.clone())));

    mock.set_down(Some(unavailable()));
    assert_eq!(runner.run_once().await.unwrap(), 1);
    let items = rows(&t.db, import_id).await;
    assert_eq!(items.len(), 6, "every row is recorded");
    assert!(
        items
            .iter()
            .all(|r| r.outcome == ImportOutcome::PendingRetry)
    );
    assert!(items.iter().all(|r| r.error.is_some()));
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(imp.status, ImportStatus::Pending);
    assert!(imp.error.as_deref().unwrap().contains("waiting"));
    assert_accounted(&t.db, ada.id, import_id).await;
    let queued = job::Entity::find()
        .filter(job::Column::JobType.eq(stacks_core::entity::enums::JobType::Import))
        .one(&t.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.status, JobStatus::Pending, "the job is rescheduled");
    assert!(
        queued.run_at.to_utc() > chrono::Utc::now(),
        "with a backoff"
    );
    assert!(queued.max_attempts > 3);
    assert!(
        LibraryService::new(t.db.clone())
            .all(ada.id)
            .await
            .unwrap()
            .is_empty()
    );

    // The backoff passes; AniList is back.
    mock.set_down(None);
    make_due(&t.db).await;
    assert_eq!(runner.run_once().await.unwrap(), 1);
    use ImportOutcome::*;
    assert_eq!(
        outcomes(&rows(&t.db, import_id).await),
        [Matched, Matched, Matched, Unmatched, Matched, Failed]
    );
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(imp.status, ImportStatus::Planned);
    assert_eq!(imp.error, None);
    assert_accounted(&t.db, ada.id, import_id).await;
    let done = job::Entity::find_by_id(queued.id)
        .one(&t.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.status, JobStatus::Completed);
}

/// TMDB rows name their title outright, so an outage only costs metadata:
/// the rows are matched to placeholders the refresh job fills later.
#[tokio::test]
async fn a_tmdb_import_during_an_outage_matches_placeholders() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    mock.set_down(Some(unavailable()));
    let import_id = submit(
        &t.db,
        ada.id,
        ImportSource::TmdbJson,
        &fixture("tmdb-account.json"),
    )
    .await;
    let report = pipeline_for(&t.db, &mock)
        .run(import_id)
        .await
        .unwrap()
        .counts;
    assert_eq!((report.matched, report.pending_retry), (4, 0));
    let fight_club = catalog::find_by_ref(&t.db, &id("tmdb:movie:550"))
        .await
        .unwrap()
        .unwrap();
    assert!(fight_club.refresh_error.is_some(), "a placeholder");
}

/// A TMDB row that does not say whether it is a movie or a show needs TMDB
/// to tell: while TMDB is down the row waits, it is not unmatched.
#[tokio::test]
async fn a_tmdb_row_without_a_kind_waits_out_an_outage() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    let file = br#"{"page": 1, "results": [{"id": 550, "rating": 8}]}"#;
    let import_id = submit(&t.db, ada.id, ImportSource::TmdbJson, file).await;
    assert_eq!(rows(&t.db, import_id).await.len(), 0);
    mock.set_down(Some(unavailable()));
    let run = pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
    assert_eq!(run.status, ImportStatus::Pending);
    assert_eq!((run.counts.pending_retry, run.counts.unmatched), (1, 0));
    let items = rows(&t.db, import_id).await;
    assert_eq!(items[0].raw["kind"], serde_json::Value::Null, "no kind");
    assert_eq!(outcomes(&items), [ImportOutcome::PendingRetry]);

    mock.set_down(None);
    let run = pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
    assert_eq!((run.status, run.counts.matched), (ImportStatus::Planned, 1));
    pipeline::adopt(&t.db, import_id).await.unwrap();
    assert!(entry_for(&t.db, ada.id, "tmdb:movie:550").await.is_some());
}

/// A completed row without a finish date leaves run 1's finish empty: no
/// date is invented for the first watch either.
#[tokio::test]
async fn a_completed_row_without_a_finish_date_leaves_it_empty() {
    let t = test_db!();
    let ada = common::listener(&t.db).await;
    let mock = Mock::scripted();
    let file = br#"{"data": [{
        "node": {"id": 30, "title": "Neon Genesis Evangelion", "media_type": "tv",
                 "num_episodes": 26},
        "list_status": {"status": "completed", "score": 0, "num_episodes_watched": 26,
                        "start_date": "2024-01-05"}
    }]}"#;
    let import_id = submit(&t.db, ada.id, ImportSource::MalJson, file).await;
    let pipeline = pipeline_for(&t.db, &mock).notifying(common::channels().configured());
    let report = pipeline.run(import_id).await.unwrap().counts;
    assert_eq!(report.matched, 1);
    // Its plan is told of once, however often the job runs.
    pipeline.run(import_id).await.unwrap();
    let told = common::queued_events(&t.db, ada.id).await;
    assert_eq!(told, [import_id.to_string()]);
    settle_and_adopt(&t.db, import_id).await;
    let eva = entry_for(&t.db, ada.id, "anilist:show:30").await.unwrap();
    assert_eq!(eva.entry.status, EntryStatus::Completed);
    let runs = LibraryService::new(t.db.clone())
        .runs(ada.id, eva.media.id)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].started_on, NaiveDate::from_ymd_opt(2024, 1, 5));
    assert_eq!(runs[0].completed_on, None, "no finish date is invented");
    assert_eq!(runs[0].completed_precision, None);
}

async fn find(db: &sea_orm::DatabaseConnection, user: Uuid, id: Uuid) -> import::Model {
    pipeline::find_for_user(db, user, id)
        .await
        .unwrap()
        .unwrap()
}

async fn make_due(db: &sea_orm::DatabaseConnection) {
    db.execute_unprepared("UPDATE jobs SET run_at = now()")
        .await
        .unwrap();
}

/// The import job of `import_id`.
async fn import_job(db: &sea_orm::DatabaseConnection) -> job::Model {
    job::Entity::find()
        .filter(job::Column::JobType.eq(stacks_core::entity::enums::JobType::Import))
        .one(db)
        .await
        .unwrap()
        .unwrap()
}

/// A stored file that no longer parses fails the import for good: the job
/// is done, and no notification is queued for it.
#[tokio::test]
async fn an_import_whose_file_no_longer_parses_fails_without_a_completion_notice() {
    let t = test_db!();
    let ada = common::listener(&t.db).await;
    let mock = Mock::scripted();
    let import_id = submit(&t.db, ada.id, ImportSource::TmdbJson, TMDB).await;
    t.db.execute_unprepared("UPDATE imports SET original_file = 'not json'::bytea")
        .await
        .unwrap();
    let runner = JobRunner::new(
        JobContext::new(t.db.clone(), Arc::new(mock.clone())).with_channels(common::channels()),
    );
    assert_eq!(runner.run_once().await.unwrap(), 1);
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(imp.status, ImportStatus::Failed);
    assert!(imp.error.is_some());
    assert_eq!(import_job(&t.db).await.status, JobStatus::Completed);
    assert_eq!(common::count(&t.db, "notification_outbox").await, 0);
}

/// A row matched by hand while the import job is matching the same row keeps
/// the title the user gave it.
#[tokio::test]
async fn a_row_matched_while_the_job_works_on_it_keeps_the_users_title() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let mock = Mock::scripted();
    let file = fixture("mal-animelist.xml");
    let import_id = submit(&t.db, ada.id, ImportSource::MalXml, &file).await;
    // An outage first: every row waits, and so may be matched by hand.
    mock.set_down(Some(unavailable()));
    pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
    assert_eq!(
        rows(&t.db, import_id).await[0].outcome,
        ImportOutcome::PendingRetry
    );
    mock.set_down(None);

    // The job reaches Evangelion's MAL lookup and is held there.
    let (entered, release, job) = held_at_evangelion(&t.db, &mock, import_id);
    entered.notified().await;
    pipeline_for(&t.db, &mock)
        .match_by_hand(import_id, 1, &id("anilist:show:1"))
        .await
        .unwrap();
    let by_hand = rows(&t.db, import_id).await.remove(0);
    release.notify_one();
    let run = job.await.unwrap().unwrap();

    assert_eq!(run.status, ImportStatus::Planned);
    let row = &rows(&t.db, import_id).await[0];
    assert_eq!(
        (row.outcome, row.matched_media_id, row.matched_by),
        (
            ImportOutcome::Matched,
            by_hand.matched_media_id,
            Some(MatchMethod::Hand)
        ),
        "the job left the row alone"
    );
    assert_accounted(&t.db, ada.id, import_id).await;
}

/// An import discarded while its job works on it stays discarded: the job
/// stops, and no notification says it is ready.
#[tokio::test]
async fn an_import_discarded_while_the_job_works_on_it_stays_so() {
    let t = test_db!();
    let ada = common::listener(&t.db).await;
    let mock = Mock::scripted();
    let file = fixture("mal-animelist.xml");
    let import_id = submit(&t.db, ada.id, ImportSource::MalXml, &file).await;
    let (entered, release, job) = held_at_evangelion(&t.db, &mock, import_id);
    entered.notified().await;
    pipeline::discard(&t.db, import_id).await.unwrap();
    release.notify_one();
    let run = job.await.unwrap().unwrap();
    assert_eq!(run.status, ImportStatus::Discarded);
    assert_eq!(run.settled, 1, "the row in hand, and no other");
    let imp = find(&t.db, ada.id, import_id).await;
    assert_eq!(imp.status, ImportStatus::Discarded);
    assert_eq!(common::count(&t.db, "notification_outbox").await, 0);
}

type Run = Result<pipeline::RunReport, ImportExportError>;

/// The import job, held at the MAL lookup of Evangelion until released.
fn held_at_evangelion(
    db: &sea_orm::DatabaseConnection,
    mock: &Mock,
    import_id: Uuid,
) -> (
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<Run>,
) {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    mock.script().gate = Some((30, entered.clone(), release.clone()));
    let pipeline = pipeline_for(db, mock).notifying(common::channels().configured());
    let job = tokio::spawn(async move { pipeline.run(import_id).await });
    (entered, release, job)
}
