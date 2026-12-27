//! A pasted MyDramaList list from upload to library: matching it on TMDB,
//! asking where that is not certain, what its own lists become, and a match
//! remembered for the next copy. What the text is read as is in
//! `import_mdl.rs`.

use sea_orm::sea_query::Expr;
use stacks_core::blocklist::BlocklistService;
use stacks_core::entity::enums::MediaKind;
use stacks_core::import_export::import::pipeline::{
    EpisodeNote, Readiness, episode_note, list_choices, plan_of, row_of,
};
use stacks_core::import_export::import::plan::{Effect, Plan};
use stacks_core::import_export::models::{ListChoice, UnmappedList};

use super::*;

const LANTERNS: &str = "tmdb:show:101";
const FERRY: &str = "tmdb:show:201";
const FILM: &str = "tmdb:movie:301";
const TIDE: &str = "tmdb:show:401";

/// TMDB as these lists meet it: two seasons of Paper Lanterns are one show,
/// and Ferry is a name two shows have.
fn tmdb() -> Mock {
    let mock = Mock::default();
    {
        let mut s = mock.script();
        for (raw, known) in [
            (LANTERNS, ("Paper Lanterns", 2020, Some(16))),
            (FERRY, ("Ferry", 2018, Some(12))),
            ("tmdb:show:202", ("Ferry", 2009, Some(20))),
            (FILM, ("The Long Kite", 2016, None)),
            (TIDE, ("Slow Tide", 2021, Some(10))),
        ] {
            s.titles.insert(id(raw), known);
        }
        for (query, found) in [
            ("Paper Lanterns", vec![LANTERNS]),
            // What a later season's own name finds is not much.
            ("paper lanterns", vec![LANTERNS]),
            ("Paper Lanterns 2", vec![]),
            ("Ferry", vec!["tmdb:show:202", FERRY]),
            ("The Long Kite", vec![FILM]),
            ("Slow Tide", vec![TIDE]),
        ] {
            let found = found.into_iter().map(id).collect();
            s.searches.insert(query.into(), found);
        }
    }
    mock
}

/// Rows of `title | status | country | year | type | score | progress`.
fn copied(rows: &[&str]) -> String {
    let mut text =
        "Home\n#\tTitle\tStatus\tCountry\tYear\tType\tScore\tProgress\tNotes\n".to_owned();
    for (n, row) in (1..).zip(rows) {
        let cells: Vec<&str> = row.split(" | ").collect();
        text += &format!(
            "{n}\n{}\n\t{}\n{}\n\n{}\n\n\n",
            cells[0],
            cells[1..5].join(" \t"),
            cells[5],
            cells[6]
        );
    }
    text + "MyDramaList\n© Copyright 2026. All rights reserved.\n"
}

const LIST: &[&str] = &[
    "Paper Lanterns | Completed | South Korea | 2020 | Drama | 9.5 | 16/16",
    "Ferry | Watching | Japan | 2018 | Drama | 0.0 | 3/12",
    "The Long Kite | Completed | China | 2016 | Movie | 8.0 | 1/1",
];

async fn run(db: &sea_orm::DatabaseConnection, mock: &Mock, user: Uuid, text: &str) -> Uuid {
    let import_id = submit(db, user, ImportSource::MdlPaste, text.as_bytes()).await;
    let run = pipeline_for(db, mock).run(import_id).await.unwrap();
    assert_eq!(run.status, ImportStatus::Planned);
    import_id
}

/// The title each row was matched to, and how.
async fn titles(
    db: &sea_orm::DatabaseConnection,
    import_id: Uuid,
) -> Vec<Option<(String, MatchMethod)>> {
    let mut out = Vec::new();
    for row in rows(db, import_id).await {
        let title = match row.matched_media_id {
            None => None,
            Some(media) => {
                let refs = catalog::primary_refs(db, &[media]).await.unwrap();
                Some((refs[&media].to_string(), row.matched_by.unwrap()))
            }
        };
        out.push(title);
    }
    out
}

async fn plan(
    db: &sea_orm::DatabaseConnection,
    user: Uuid,
    import_id: Uuid,
    row: usize,
    kind: MediaKind,
) -> Option<Plan> {
    let import = pipeline::find_for_user(db, user, import_id).await.unwrap();
    let choices = list_choices(&import.unwrap()).unwrap();
    let item = rows(db, import_id).await.remove(row - 1);
    plan_of(&item, kind, &choices).map(|(_, plan)| plan)
}

async fn note(
    db: &sea_orm::DatabaseConnection,
    import_id: Uuid,
    row: usize,
) -> Option<EpisodeNote> {
    let item = rows(db, import_id).await.remove(row - 1);
    episode_note(&item, &row_of(&item).unwrap())
}

async fn left(db: &sea_orm::DatabaseConnection, user: Uuid, import_id: Uuid) -> Readiness {
    let import = pipeline::find_for_user(db, user, import_id).await.unwrap();
    Readiness::of(&import.unwrap(), &rows(db, import_id).await)
}

#[tokio::test]
async fn a_list_is_matched_on_tmdb_and_adopting_it_again_adds_nothing() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let import_id = run(&t.db, &mock, ada, &copied(LIST)).await;
    let by_name = |title: &str| Some((title.to_owned(), MatchMethod::Title));
    // The year tells the two of one name apart.
    assert_eq!(
        titles(&t.db, import_id).await,
        [by_name(LANTERNS), by_name(FERRY), by_name(FILM)]
    );
    pipeline::adopt(&t.db, import_id).await.unwrap();
    let lanterns = entry_for(&t.db, ada, LANTERNS).await.unwrap();
    assert_eq!(lanterns.entry.status, EntryStatus::Completed);
    assert_eq!(lanterns.entry.score, Some(95));
    assert_eq!(lanterns.progress.unwrap().current_run_episodes, 16);
    let before = plans::library_tables(&t.db).await;

    let calls = mock.script().calls;
    let again = run(&t.db, &mock, ada, &copied(LIST)).await;
    let known = |title: &str| Some((title.to_owned(), MatchMethod::EarlierImport));
    assert_eq!(
        titles(&t.db, again).await,
        [known(LANTERNS), known(FERRY), known(FILM)]
    );
    assert_eq!(mock.script().calls, calls, "a known title is not asked for");
    pipeline::adopt(&t.db, again).await.unwrap();
    assert_eq!(plans::library_tables(&t.db).await, before);
}

#[tokio::test]
async fn a_row_its_title_contradicts_is_asked_about() {
    let t = test_db!();
    let ada = common::user(&t.db).await.id;
    let import_id = run(
        &t.db,
        &tmdb(),
        ada,
        &copied(&[
            // Another year, and another kind.
            "Paper Lanterns | Completed | South Korea | 2012 | Drama | 0.0 | 16/16",
            "The Long Kite | Completed | China | 2016 | Drama | 0.0 | 30/30",
            "Nobody Knows It | Completed | China | 2016 | Drama | 0.0 | 30/30",
        ]),
    )
    .await;
    let found = rows(&t.db, import_id).await;
    assert_eq!(outcomes(&found), [ImportOutcome::Unmatched; 3]);
    let candidates = matching::stored_candidates(found[0].candidates.clone());
    assert_eq!(candidates[0].reference, LANTERNS);
}

/// Season 2 is a title of its own on MyDramaList, and none on TMDB.
#[tokio::test]
async fn a_later_season_is_asked_about_and_logs_nothing_as_season_one() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let list = copied(&["Paper Lanterns 2 | Completed | South Korea | 2022 | Drama | 8.0 | 12/12"]);
    let import_id = run(&t.db, &mock, ada, &list).await;
    let found = rows(&t.db, import_id).await;
    assert_eq!(found[0].outcome, ImportOutcome::Unmatched);
    // The show it belongs to is offered, though its own name finds nothing.
    let candidates = matching::stored_candidates(found[0].candidates.clone());
    assert_eq!(candidates[0].reference, LANTERNS);

    pipeline_for(&t.db, &mock)
        .match_by_hand(import_id, 1, &id(LANTERNS))
        .await
        .unwrap();
    assert_eq!(
        note(&t.db, import_id, 1).await,
        Some(EpisodeNote::LaterSeason)
    );
    // It is not one of the rows that can be marked, either.
    let mark = Decision::MarkWatched { watched: true };
    let refused = pipeline::decide(&t.db, import_id, Some(&[1]), &mark).await;
    assert!(matches!(refused, Err(DecideError::NotAllowed { .. })));
    pipeline::adopt(&t.db, import_id).await.unwrap();
    let entry = entry_for(&t.db, ada, LANTERNS).await.unwrap();
    assert_eq!(entry.entry.score, Some(80));
    assert_eq!(entry.progress.unwrap().current_run_episodes, 0);

    // The match is remembered, and still logs nothing as season 1. Another
    // user is asked.
    let again = run(&t.db, &mock, ada, &list).await;
    assert_eq!(
        titles(&t.db, again).await,
        [Some((LANTERNS.to_owned(), MatchMethod::EarlierImport))]
    );
    assert_eq!(note(&t.db, again, 1).await, Some(EpisodeNote::LaterSeason));
    let bob = common::user(&t.db).await.id;
    let theirs = run(&t.db, &mock, bob, &list).await;
    assert_eq!(titles(&t.db, theirs).await, [None]);
}

/// A title TMDB has under another name, a year earlier, looks like a later
/// season of it. Its owner can say it is not.
#[tokio::test]
async fn a_row_taken_for_a_later_season_can_be_said_to_be_the_first() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let import_id = run(
        &t.db,
        &mock,
        ada,
        &copied(&[
            "Room No. 9 | Completed | Taiwan | 2022 | Drama | 8.0 | 10/10",
            "Ferry | Watching | Japan | 2018 | Drama | 0.0 | 3/12",
        ]),
    )
    .await;
    let by_hand = async |title| {
        let pipeline = pipeline_for(&t.db, &mock);
        pipeline.match_by_hand(import_id, 1, &id(title)).await
    };
    let decide = async |row, first| {
        let decision = Decision::FirstSeason { first };
        pipeline::decide(&t.db, import_id, Some(&[row]), &decision).await
    };
    let logs = async || {
        let plan = plan(&t.db, ada, import_id, 1, MediaKind::Show).await;
        (note(&t.db, import_id, 1).await, plan.unwrap().logs)
    };
    let later = (Some(EpisodeNote::LaterSeason), 0);
    let first = (Some(EpisodeNote::FirstSeason), 10);
    by_hand(TIDE).await.unwrap();
    assert_eq!(logs().await, later);
    decide(1, true).await.unwrap();
    assert_eq!(logs().await, first);
    decide(1, false).await.unwrap();
    assert_eq!(logs().await, later);
    // One that does not look like a later season has nothing to say.
    let refused = decide(2, true).await;
    assert!(matches!(refused, Err(DecideError::NotAllowed { .. })));

    // It is said of the title the row had, not of another.
    decide(1, true).await.unwrap();
    by_hand(TIDE).await.unwrap();
    assert_eq!(logs().await, first);
    by_hand(LANTERNS).await.unwrap();
    assert_eq!(logs().await, later);
    by_hand(TIDE).await.unwrap();
    decide(1, true).await.unwrap();
    pipeline::adopt(&t.db, import_id).await.unwrap();
    let tide = entry_for(&t.db, ada, TIDE).await.unwrap();
    assert_eq!(tide.progress.unwrap().current_run_episodes, 10);
}

/// A copy with ids finds a match made without, and the other way round; two
/// ids are two titles, whatever they are called.
#[tokio::test]
async fn a_match_is_remembered_by_its_mydramalist_id() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let text = copied(&["The Ferryman | Watching | Japan | 2018 | Drama | 0.0 | 3/12"]);
    let with_id = |id: u32, text: &str| {
        let html = format!("<a href=\"/{id}-ferry\">The Ferryman</a>");
        serde_json::json!({ "text": text, "html": html }).to_string()
    };
    let first = run(&t.db, &mock, ada, &with_id(7, &text)).await;
    assert_eq!(titles(&t.db, first).await, [None]);
    pipeline_for(&t.db, &mock)
        .match_by_hand(first, 1, &id(FERRY))
        .await
        .unwrap();
    let known = [Some((FERRY.to_owned(), MatchMethod::EarlierImport))];
    // By id, though the year the page gives has changed since.
    let moved = with_id(7, &text.replace("2018", "2019"));
    let by_id = run(&t.db, &mock, ada, &moved).await;
    assert_eq!(titles(&t.db, by_id).await, known);
    let other = run(&t.db, &mock, ada, &with_id(8, &text)).await;
    assert_eq!(titles(&t.db, other).await, [None]);
    let by_name = run(&t.db, &mock, ada, &text).await;
    assert_eq!(titles(&t.db, by_name).await, known);
}

const LISTS: &[&str] = &[
    "Paper Lanterns | Undecided | South Korea | 2020 | Drama | 0.0 | 0/16",
    "Ferry | Not Interested | Japan | 2018 | Drama | 0.0 | 0/12",
    "Slow Tide | Not Interested | Taiwan | 2021 | Drama | 0.0 | 0/10",
];

fn place(list: UnmappedList, choice: ListChoice) -> Decision {
    Decision::PlaceList { list, choice }
}

#[tokio::test]
async fn lists_with_no_status_wait_for_one_choice_each() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    // Slow Tide is in the library, so it is not blocked unless that is chosen.
    let tide = stacks_core::media::MediaService::new(t.db.clone(), Arc::new(mock.clone()))
        .ensure_in_catalog(&id(TIDE))
        .await
        .unwrap();
    let watching = EntryPatch {
        status: Some(EntryStatus::Watching),
        ..Default::default()
    };
    let library = LibraryService::new(t.db.clone());
    library.upsert(ada, tide.id, watching).await.unwrap();

    let import_id = submit(&t.db, ada, ImportSource::MdlPaste, copied(LISTS).as_bytes()).await;
    let undecided = place(UnmappedList::Undecided, ListChoice::Planning);
    let early = pipeline::decide(&t.db, import_id, None, &undecided).await;
    assert!(matches!(
        early,
        Err(DecideError::NotPlanned(ImportStatus::Pending))
    ));
    pipeline_for(&t.db, &mock).run(import_id).await.unwrap();
    assert_eq!(
        left(&t.db, ada, import_id).await,
        Readiness {
            unplaced: vec![UnmappedList::Undecided, UnmappedList::NotInterested],
            ..Default::default()
        }
    );
    let refused = pipeline::adopt(&t.db, import_id).await;
    assert!(refused.unwrap_err().to_string().contains("2 lists"));
    assert_eq!(plan(&t.db, ada, import_id, 1, MediaKind::Show).await, None);

    pipeline::decide(&t.db, import_id, None, &undecided)
        .await
        .unwrap();
    let block = place(UnmappedList::NotInterested, ListChoice::Blocklist);
    pipeline::decide(&t.db, import_id, None, &block)
        .await
        .unwrap();
    assert!(left(&t.db, ada, import_id).await.is_ready());
    let effect = async |row| {
        let plan = plan(&t.db, ada, import_id, row, MediaKind::Show).await;
        plan.unwrap().effect
    };
    assert_eq!(effect(1).await, Effect::Added);
    assert_eq!(effect(2).await, Effect::Blocklisted);
    assert_eq!(effect(3).await, Effect::Unchanged);
    let file = Decision::Use {
        side: Side::File,
        fields: vec![PlanField::Blocklist],
    };
    pipeline::decide(&t.db, import_id, Some(&[3]), &file)
        .await
        .unwrap();
    assert_eq!(effect(3).await, Effect::Blocklisted);

    // Blocked meanwhile, a title is planned again rather than taken as told.
    let blocklist = BlocklistService::new(t.db.clone());
    blocklist.block(ada, tide.id).await.unwrap();
    let outdated = pipeline::adopt(&t.db, import_id).await;
    assert!(
        matches!(&outdated, Err(pipeline::AdoptError::Outdated(rows)) if rows == &[3]),
        "{outdated:?}"
    );
    assert_eq!(effect(3).await, Effect::Unchanged);
    pipeline::adopt(&t.db, import_id).await.unwrap();
    let planned = entry_for(&t.db, ada, LANTERNS).await.unwrap();
    assert_eq!(planned.entry.status, EntryStatus::Planning);
    assert!(entry_for(&t.db, ada, FERRY).await.is_none());
    let tide = entry_for(&t.db, ada, TIDE).await.unwrap();
    assert_eq!(tide.entry.status, EntryStatus::Watching);
    let blocked = blocklist.blocked_refs(ada).await.unwrap();
    assert_eq!(blocked, HashSet::from([id(FERRY), id(TIDE)]));
}

#[tokio::test]
async fn a_list_left_out_comes_back_whole_or_row_by_row() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let import_id = run(&t.db, &mock, ada, &copied(LISTS)).await;
    let aside = place(UnmappedList::NotInterested, ListChoice::SetAside);
    let undecided = place(UnmappedList::Undecided, ListChoice::SetAside);
    for decision in [&aside, &undecided] {
        pipeline::decide(&t.db, import_id, None, decision)
            .await
            .unwrap();
    }
    use ImportOutcome::{Matched, SetAside};
    assert_eq!(outcomes(&rows(&t.db, import_id).await), [SetAside; 3]);
    assert!(left(&t.db, ada, import_id).await.is_ready());

    let block = place(UnmappedList::NotInterested, ListChoice::Blocklist);
    pipeline::decide(&t.db, import_id, None, &block)
        .await
        .unwrap();
    let now = outcomes(&rows(&t.db, import_id).await);
    assert_eq!(now, [SetAside, Matched, Matched]);

    // One of them taken back in is a row nobody has said what becomes of.
    pipeline::decide(&t.db, import_id, None, &aside)
        .await
        .unwrap();
    pipeline::decide(&t.db, import_id, Some(&[2]), &Decision::Include)
        .await
        .unwrap();
    let asked = left(&t.db, ada, import_id).await.unplaced;
    assert_eq!(asked, [UnmappedList::NotInterested]);
    let now = outcomes(&rows(&t.db, import_id).await);
    assert_eq!(now, [SetAside, Matched, SetAside]);
    // So is one given another title by hand.
    pipeline::decide(&t.db, import_id, None, &aside)
        .await
        .unwrap();
    pipeline_for(&t.db, &mock)
        .match_by_hand(import_id, 3, &id(FILM))
        .await
        .unwrap();
    let asked = left(&t.db, ada, import_id).await.unplaced;
    assert_eq!(asked, [UnmappedList::NotInterested]);
    assert_accounted(&t.db, ada, import_id).await;
}

#[tokio::test]
async fn completed_with_none_watched_logs_nothing_until_it_is_marked() {
    let t = test_db!();
    let mock = tmdb();
    let ada = common::user(&t.db).await.id;
    let list = copied(&[
        "Paper Lanterns | Completed | South Korea | 2020 | Drama | 9.0 | 0/16",
        "The Long Kite | Completed | China | 2016 | Movie | 8.0 | 0/1",
        "Ferry | Watching | Japan | 2018 | Drama | 0.0 | 0/12",
        "Slow Tide | Completed | Taiwan | 2021 | Drama | 0.0 | 0/?",
    ]);
    let import_id = run(&t.db, &mock, ada, &list).await;
    let logs = async || {
        let mut logs = Vec::new();
        for (row, kind) in [
            (1, MediaKind::Show),
            (2, MediaKind::Movie),
            (3, MediaKind::Show),
            (4, MediaKind::Show),
        ] {
            let plan = plan(&t.db, ada, import_id, row, kind).await.unwrap();
            logs.push(plan.logs);
        }
        logs
    };
    assert_eq!(logs().await, [0, 0, 0, 0]);
    let none = Some(EpisodeNote::NoneWatched);
    assert_eq!(note(&t.db, import_id, 1).await, none);
    assert_eq!(note(&t.db, import_id, 3).await, None);

    let mark = |watched| Decision::MarkWatched { watched };
    pipeline::decide(&t.db, import_id, None, &mark(true))
        .await
        .unwrap();
    // How long Slow Tide is, neither the file nor its catalog row says for
    // one season.
    assert_eq!(logs().await, [16, 1, 0, 0]);
    assert_eq!(note(&t.db, import_id, 4).await, none);
    for row in [3, 4] {
        let refused = pipeline::decide(&t.db, import_id, Some(&[row]), &mark(true)).await;
        assert!(matches!(refused, Err(DecideError::NotAllowed { .. })));
    }
    // The catalog's count is all of a title's episodes, so it only counts for
    // one season.
    for (seasons, watched) in [(2, 0), (1, 10)] {
        media::Entity::update_many()
            .col_expr(media::Column::SeasonCount, Expr::value(seasons))
            .filter(media::Column::Title.eq("Slow Tide"))
            .exec(&t.db)
            .await
            .unwrap();
        pipeline::decide(&t.db, import_id, None, &mark(true))
            .await
            .unwrap();
        assert_eq!(logs().await, [16, 1, 0, watched]);
    }
    pipeline::decide(&t.db, import_id, Some(&[2]), &mark(false))
        .await
        .unwrap();
    assert_eq!(logs().await, [16, 0, 0, 10]);
    pipeline::adopt(&t.db, import_id).await.unwrap();
    let lanterns = entry_for(&t.db, ada, LANTERNS).await.unwrap();
    assert_eq!(lanterns.progress.unwrap().current_run_episodes, 16);
    let film = entry_for(&t.db, ada, FILM).await.unwrap();
    assert_eq!(film.entry.status, EntryStatus::Completed);
    assert_eq!(film.entry.score, Some(80));
    assert_eq!(film.progress.map_or(0, |p| p.current_run_episodes), 0);

    // Another title has its own episodes to be asked about.
    let again = run(&t.db, &mock, ada, &list).await;
    pipeline::decide(&t.db, again, None, &mark(true))
        .await
        .unwrap();
    pipeline_for(&t.db, &mock)
        .match_by_hand(again, 1, &id(TIDE))
        .await
        .unwrap();
    assert_ne!(
        note(&t.db, again, 1).await,
        Some(EpisodeNote::MarkedWatched)
    );
}
