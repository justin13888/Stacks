//! An import's rows on their own, with no metadata provider: what each
//! parser reads from its source's export, and the entry, runs and plays an
//! already-matched row becomes when its plan is adopted against PostgreSQL
//! 18: always what the plan said. Matching, the pipeline and outages are in
//! `imports.rs`.

mod common;
#[path = "backup/dataset.rs"]
mod dataset;

use std::collections::{BTreeSet, HashSet};

use chrono::NaiveDate;
use proptest::prelude::*;
use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseConnection, Set};
use stacks_core::entity::enums::{DatePrecision, ImportOutcome, ImportSource, PlaySource};
use stacks_core::entity::{import_item, media};
use stacks_core::import_export::import::pipeline::{self, AdoptError};
use stacks_core::import_export::import::plan::{Choices, Effect, Plan, PlanField, Side, Values};
use stacks_core::import_export::import::report::Parsed;
use stacks_core::import_export::import::{mal, tmdb};
use stacks_core::import_export::models::ImportDate;
use stacks_core::import_export::{ImportEntry, ImportExportError};
use stacks_core::library::{LibraryService, RunDate};
use stacks_core::media::MediaKind;
use stacks_core::media::catalog;
use stacks_core::tags::TagService;
use uuid::Uuid;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/import_export");

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{FIXTURES}/{name}")).expect("fixture exists")
}

/// What a parser reads the rows of a file as.
fn read(parse: fn(&[u8]) -> Result<Parsed, ImportExportError>, file: &[u8]) -> Vec<ImportEntry> {
    parse(file).unwrap().entries()
}

const TMDB: &[u8] = br#"[{"tmdb_id": 550, "title": "Fight Club", "media_type": "movie"}]"#;

// ------------------------------------------------------------------ parsers

#[test]
fn the_mal_xml_fixture_reads_every_field_mal_gives() {
    let rows = read(mal::parse_mal_xml, &fixture("mal-animelist.xml"));
    assert_eq!(rows.len(), 6);
    let eva = &rows[0];
    assert_eq!(eva.external_ids.mal_id.as_deref(), Some("30"));
    assert_eq!(eva.title.as_deref(), Some("Shinseiki Evangelion"));
    assert_eq!(eva.kind, Some(MediaKind::Show));
    assert_eq!(eva.total_episodes, Some(26));
    assert_eq!(eva.status.as_deref(), Some("completed"));
    assert_eq!(eva.score, Some(100));
    assert_eq!(eva.progress, Some(26));
    assert_eq!(eva.rewatch_count, Some(1));
    assert!(!eva.rewatching);
    assert_eq!(eva.notes.as_deref(), Some("Watched the Rebuilds after."));
    assert_eq!(eva.tags, ["mecha"]);
    assert_eq!(
        eva.started.map(|d| (d.date, d.precision)),
        Some((
            NaiveDate::from_ymd_opt(2024, 1, 5).unwrap(),
            DatePrecision::Day
        ))
    );
    let op = &rows[1];
    // MAL's 0 is "no score", and 0 episodes is "unknown".
    assert_eq!(op.score, None);
    assert_eq!(op.total_episodes, None);
    assert_eq!(op.notes, None);
    assert_eq!(op.started.map(|d| d.precision), Some(DatePrecision::Month));
    assert_eq!(op.completed, None, "0000-00-00 is no date");
    assert_eq!(
        rows[2].started.map(|d| d.precision),
        Some(DatePrecision::Year)
    );
    assert_eq!(rows[3].status.as_deref(), Some("dropped"));
    assert_eq!(rows[4].status.as_deref(), Some("planning"));
    assert_eq!(rows[5].kind, Some(MediaKind::Movie));
}

#[test]
fn the_mal_api_fixture_reads_every_field_mal_gives() {
    let rows = read(mal::parse_mal_json, &fixture("mal-animelist.json"));
    assert_eq!(rows.len(), 4);
    let eva = &rows[0];
    assert_eq!(eva.title.as_deref(), Some("Neon Genesis Evangelion"));
    assert_eq!(eva.year, Some(1995));
    assert!(eva.rewatching);
    assert_eq!(eva.rewatch_count, Some(1));
    assert_eq!(eva.completed.map(|d| d.precision), Some(DatePrecision::Day));
    assert_eq!(
        rows[1].started.map(|d| d.precision),
        Some(DatePrecision::Month)
    );
    assert_eq!(rows[2].status.as_deref(), Some("paused"));
    // Several pages, or the bare `data` array, read the same.
    let doc: serde_json::Value = serde_json::from_slice(&fixture("mal-animelist.json")).unwrap();
    let pages = serde_json::json!([doc.clone(), doc.clone()]);
    assert_eq!(
        read(mal::parse_mal_json, pages.to_string().as_bytes()).len(),
        8
    );
    let bare = doc["data"].to_string();
    assert_eq!(read(mal::parse_mal_json, bare.as_bytes()), rows);
}

#[test]
fn each_tmdb_shape_reads() {
    let account = read(tmdb::parse_tmdb_json, &fixture("tmdb-account.json"));
    assert_eq!(account.len(), 4, "a title on three lists is one row");
    let row = |tmdb_id: &str| {
        account
            .iter()
            .find(|r| r.external_ids.tmdb_id.as_deref() == Some(tmdb_id))
            .unwrap()
    };
    let fight_club = row("550");
    assert_eq!(fight_club.kind, Some(MediaKind::Movie));
    assert_eq!(fight_club.status.as_deref(), Some("completed"));
    assert_eq!(fight_club.score, Some(95));
    assert_eq!(fight_club.favourite, Some(true));
    assert_eq!(fight_club.year, Some(1999));
    let breaking_bad = row("1396");
    assert_eq!(breaking_bad.kind, Some(MediaKind::Show));
    assert_eq!(breaking_bad.score, Some(100), "v4's account_rating");
    assert_eq!(row("13").status.as_deref(), Some("planning"));
    assert_eq!(row("64010").kind, Some(MediaKind::Show));

    let page = read(tmdb::parse_tmdb_json, &fixture("tmdb-rated-page.json"));
    assert_eq!(page.len(), 2);
    let rated = page.iter().find(|r| r.score.is_some()).unwrap();
    assert_eq!(
        (rated.status.as_deref(), rated.score),
        (Some("completed"), Some(80))
    );
    let unrated = page.iter().find(|r| r.score.is_none()).unwrap();
    assert_eq!(unrated.status.as_deref(), Some("planning"));

    let loose = read(tmdb::parse_tmdb_json, &fixture("tmdb-loose.json"));
    assert_eq!(loose.len(), 3);
    assert_eq!(loose[1].kind, Some(MediaKind::Show));
}

// ------------------------------------------------------------------ adopting

fn day(y: i32, m: u32, d: u32) -> Option<ImportDate> {
    Some(ImportDate {
        date: NaiveDate::from_ymd_opt(y, m, d).unwrap(),
        precision: DatePrecision::Day,
    })
}

fn month(y: i32, m: u32) -> Option<ImportDate> {
    Some(ImportDate {
        date: NaiveDate::from_ymd_opt(y, m, 1).unwrap(),
        precision: DatePrecision::Month,
    })
}

fn row(status: Option<&str>) -> ImportEntry {
    ImportEntry {
        source: "mal".into(),
        status: status.map(str::to_owned),
        ..Default::default()
    }
}

/// A row matched to a title, and what was chosen for it.
type Matched<'a> = (&'a media::Model, ImportEntry, Choices);

/// An import of `user`'s with these rows, its plan adopted: the plan of each
/// row, as it was before that.
async fn adopt(db: &DatabaseConnection, user: Uuid, rows: &[Matched<'_>]) -> (Uuid, Vec<Plan>) {
    let source = ImportSource::TmdbJson;
    let import_id = pipeline::submit(db, user, source, None, TMDB.to_vec(), 1 << 20)
        .await
        .expect("the upload is accepted")
        .id;
    for (n, (title, entry, choices)) in (1..).zip(rows) {
        import_item::ActiveModel {
            id: Set(Uuid::now_v7()),
            import_id: Set(import_id),
            row_number: Set(n),
            raw: Set(serde_json::to_value(entry).unwrap()),
            outcome: Set(ImportOutcome::Matched),
            matched_media_id: Set(Some(title.id)),
            choices: Set(serde_json::to_value(choices).unwrap()),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }
    db.execute_unprepared(&format!(
        "UPDATE imports SET status = 'planned' WHERE id = '{import_id}'"
    ))
    .await
    .unwrap();
    // A row never planned is planned, rather than adopted unseen.
    if !rows.is_empty() {
        let unseen = pipeline::adopt(db, import_id).await;
        assert!(matches!(unseen, Err(AdoptError::Outdated(n)) if n.len() == rows.len()));
    }
    let plans = pipeline::items(db, import_id)
        .await
        .unwrap()
        .iter()
        .zip(rows)
        .map(|(item, (title, ..))| {
            pipeline::plan_of(item, title.kind, &Default::default())
                .unwrap()
                .1
        })
        .collect();
    pipeline::adopt(db, import_id).await.unwrap();
    (import_id, plans)
}

/// Adopt one row, leaving every field to the rule.
async fn adopt_row(
    db: &DatabaseConnection,
    user: Uuid,
    title: &media::Model,
    entry: &ImportEntry,
) -> Uuid {
    let row = (title, entry.clone(), Choices::new());
    adopt(db, user, &[row]).await.0
}

/// What the library now holds for a title, as its own service tells it, or
/// `None` when it is in neither the library nor the trash.
async fn values(db: &DatabaseConnection, user: Uuid, title: &media::Model) -> Option<Values> {
    let library = LibraryService::new(db.clone());
    let entry = match library.get(user, title.id).await.unwrap() {
        Some(view) => view.entry,
        None => {
            let trash = library.trash(user).await.unwrap();
            trash.into_iter().find(|e| e.media.id == title.id)?.entry
        }
    };
    let runs = library.runs(user, title.id).await.unwrap();
    let plays = library.plays(user, title.id).await.unwrap();
    let watched: HashSet<Option<Uuid>> = plays
        .iter()
        .filter(|p| p.voided_at.is_none() && Some(p.run_id) == runs.last().map(|r| r.id))
        .map(|p| p.episode_id)
        .collect();
    let on = TagService::new(db.clone())
        .get_tags_for_media(user, title.id)
        .await
        .unwrap();
    Some(Values {
        status: Some(entry.status),
        score: entry.score,
        favourite: Some(entry.favourite),
        notes: entry.notes,
        started: runs.first().and_then(RunDate::started),
        completed: runs.first().and_then(RunDate::completed),
        runs: Some(runs.len() as i32),
        episodes: Some(watched.len() as i32),
        tags: on.into_iter().map(|t| t.name).collect::<BTreeSet<_>>(),
    })
}

#[tokio::test]
async fn a_movie_row_is_one_play_dated_only_to_a_known_day() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let library = LibraryService::new(t.db.clone());

    // Completed on a known day: one play, at that day.
    let finished = common::movie(&t.db, 9001).await;
    let completed = ImportEntry {
        completed: day(2024, 3, 2),
        ..row(Some("completed"))
    };
    let import_id = adopt_row(&t.db, ada.id, &finished, &completed).await;
    let plays = library.plays(ada.id, finished.id).await.unwrap();
    assert_eq!(plays.len(), 1);
    let midnight = NaiveDate::from_ymd_opt(2024, 3, 2)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc());
    assert_eq!(plays[0].watched_at.map(|t| t.to_utc()), midnight);
    assert_eq!(
        (plays[0].source, plays[0].import_id, plays[0].episode_id),
        (PlaySource::Import, Some(import_id), None)
    );
    // The same row again adds nothing.
    adopt_row(&t.db, ada.id, &finished, &completed).await;
    assert_eq!(library.plays(ada.id, finished.id).await.unwrap().len(), 1);

    // Completed in a known month only: the play is not given a day.
    let this_month = common::movie(&t.db, 9002).await;
    let entry = ImportEntry {
        completed: month(2024, 3),
        ..row(Some("completed"))
    };
    adopt_row(&t.db, ada.id, &this_month, &entry).await;
    let plays = library.plays(ada.id, this_month.id).await.unwrap();
    assert_eq!(plays.len(), 1);
    assert_eq!(plays[0].watched_at, None);

    // Planned, with a start date that opens a run: no play.
    let planned = common::movie(&t.db, 9004).await;
    let entry = ImportEntry {
        started: day(2024, 3, 1),
        ..row(Some("planning"))
    };
    adopt_row(&t.db, ada.id, &planned, &entry).await;
    assert_eq!(library.runs(ada.id, planned.id).await.unwrap().len(), 1);
    assert!(library.plays(ada.id, planned.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_show_row_logs_season_one_episodes_and_never_a_special() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let show = common::show(&t.db, 9101).await;
    let special = catalog::ensure_episode(&t.db, show.id, 0, 1).await.unwrap();
    let first = catalog::ensure_episode(&t.db, show.id, 1, 1).await.unwrap();
    let entry = ImportEntry {
        progress: Some(1),
        ..row(Some("watching"))
    };
    adopt_row(&t.db, ada.id, &show, &entry).await;
    let library = LibraryService::new(t.db.clone());
    let plays = library.plays(ada.id, show.id).await.unwrap();
    assert_eq!(
        plays.iter().map(|p| p.episode_id).collect::<Vec<_>>(),
        [Some(first.id)],
        "not the special {}",
        special.id
    );
    assert_eq!(plays[0].watched_at, None, "an episode's day is not known");
}

#[tokio::test]
async fn a_row_opens_a_run_only_when_it_says_the_title_was_watched() {
    let t = test_db!();
    let ada = common::user(&t.db).await;
    let library = LibraryService::new(t.db.clone());
    let with = |set: fn(&mut ImportEntry)| {
        let mut entry = row(None);
        set(&mut entry);
        entry
    };
    let cases = [
        ("nothing", row(None), 0),
        ("planning", row(Some("planning")), 0),
        ("an episode", with(|e| e.progress = Some(1)), 1),
        ("a start date", with(|e| e.started = day(2024, 1, 1)), 1),
        ("a finish date", with(|e| e.completed = day(2024, 1, 1)), 1),
        ("a rewatch", with(|e| e.rewatch_count = Some(1)), 2),
        ("watching", row(Some("watching")), 1),
    ];
    for (n, (case, entry, runs)) in cases.into_iter().enumerate() {
        let show = common::show(&t.db, 9300 + n as i32).await;
        adopt_row(&t.db, ada.id, &show, &entry).await;
        let opened = library.runs(ada.id, show.id).await.unwrap().len();
        assert_eq!(opened, runs, "{case}");
    }
}

fn date() -> impl Strategy<Value = Option<ImportDate>> {
    let precision = prop_oneof![Just(DatePrecision::Day), Just(DatePrecision::Month)];
    // Around the day the generated libraries start their runs on.
    let day = (2022i32..=2024, 4u32..=6, 1u32..=28);
    proptest::option::of(
        (day, precision).prop_map(|((y, m, d), precision)| ImportDate {
            date: NaiveDate::from_ymd_opt(y, m, d).expect("a date"),
            precision,
        }),
    )
}

/// Anything a parser may read a row as.
fn entry() -> impl Strategy<Value = ImportEntry> {
    let status = proptest::sample::select(vec![
        "planning",
        "watching",
        "completed",
        "paused",
        "dropped",
    ]);
    (
        proptest::option::of(status),
        proptest::option::of(0i32..=100),
        proptest::option::of(any::<bool>()),
        proptest::option::of("[a-z]{1,4}"),
        (date(), date()),
        (
            proptest::option::of(0i32..=6),
            proptest::option::of(0i32..=2),
        ),
        any::<bool>(),
        proptest::collection::vec("[ab]", 0..=2),
    )
        .prop_map(
            |(status, score, favourite, notes, dates, watched, rewatching, tags)| ImportEntry {
                score,
                favourite,
                notes,
                started: dates.0,
                completed: dates.1,
                progress: watched.0,
                rewatch_count: watched.1,
                rewatching,
                tags,
                ..row(status)
            },
        )
}

fn choices() -> impl Strategy<Value = Choices> {
    let mut fields = PlanField::VALUES.to_vec();
    fields.push(PlanField::Trash);
    let side = prop_oneof![Just(Side::File), Just(Side::Library)];
    proptest::collection::btree_map(proptest::sample::select(fields), side, 0..=10)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// Whatever the library held, whatever the file says and whatever was
    /// chosen, adopting leaves every title exactly as its plan showed, and
    /// touches no other.
    #[test]
    fn the_result_is_what_the_plan_showed(
        ops in proptest::collection::vec(dataset::op(), 0..40),
        rows in proptest::collection::btree_map(0usize..6, (entry(), choices()), 1..=6),
    ) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let Some(t) = common::TestDb::new().await else { return };
            let ada = common::user(&t.db).await;
            let titles = dataset::titles(&t.db).await;
            dataset::apply(&t.db, ada.id, &titles, &ops).await;
            let mut before = Vec::new();
            for title in &titles {
                before.push(values(&t.db, ada.id, title).await);
            }

            let file: Vec<Matched> = rows
                .iter()
                .map(|(n, (entry, choices))| (&titles[*n], entry.clone(), choices.clone()))
                .collect();
            let events = common::count(&t.db, "entry_events").await;
            let (import_id, plans) = adopt(&t.db, ada.id, &file).await;
            let library = LibraryService::new(t.db.clone());
            for (n, title) in titles.iter().enumerate() {
                let now = values(&t.db, ada.id, title).await;
                let Some(at) = rows.keys().position(|row| *row == n) else {
                    assert_eq!(now, before[n], "a title the file does not name");
                    continue;
                };
                let plan = &plans[at];
                assert_eq!(plan.library, before[n]);
                assert_eq!(now.as_ref(), Some(&plan.result), "{plan:#?}");
                let live = library.get(ada.id, title.id).await.unwrap().is_some();
                assert_eq!(live, plan.effect != Effect::LeftInTrash);
                let logged = library.plays(ada.id, title.id).await.unwrap();
                let logged = logged.iter().filter(|p| p.import_id == Some(import_id));
                assert_eq!(logged.count(), plan.logs);
            }
            let quiet = |p: &Plan| matches!(p.effect, Effect::Unchanged | Effect::LeftInTrash);
            if plans.iter().all(quiet) {
                assert_eq!(common::count(&t.db, "entry_events").await, events);
            }

            // A second time, nothing.
            let events = common::count(&t.db, "entry_events").await;
            pipeline::adopt(&t.db, import_id).await.unwrap();
            assert_eq!(common::count(&t.db, "entry_events").await, events);
        });
    }
}
