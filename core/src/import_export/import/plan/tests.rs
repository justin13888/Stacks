use chrono::NaiveDate;

use super::*;

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn on(y: i32, m: u32, d: u32) -> RunDate {
    RunDate {
        date: day(y, m, d),
        precision: DatePrecision::Day,
    }
}

fn told(y: i32, m: u32, d: u32) -> ImportDate {
    ImportDate {
        date: day(y, m, d),
        precision: DatePrecision::Day,
    }
}

/// An entry with one undated run that logged the first `episodes`.
fn held(status: EntryStatus, episodes: i32) -> Held {
    Held {
        trashed: false,
        status,
        score: None,
        favourite: false,
        notes: None,
        runs: vec![HeldRun {
            number: 1,
            started: None,
            completed: None,
        }],
        watched: (1..=episodes).map(|n| (1, n)).collect(),
        played: episodes > 0,
        ever_played: episodes > 0,
        tags: BTreeSet::new(),
    }
}

fn file() -> ImportEntry {
    ImportEntry {
        status: Some("completed".into()),
        score: Some(80),
        progress: Some(12),
        ..Default::default()
    }
}

fn show(held: Option<&Held>, entry: &ImportEntry, choices: &Choices) -> Plan {
    plan(held, entry, MediaKind::Show, choices)
}

fn field(plan: &Plan, field: PlanField) -> Option<(Side, bool)> {
    plan.fields
        .iter()
        .find(|f| f.field == field)
        .map(|f| (f.using, f.conflict))
}

fn all(side: Side) -> Choices {
    PlanField::VALUES.iter().map(|f| (*f, side)).collect()
}

#[test]
fn a_title_not_in_the_library_takes_everything_the_file_says() {
    let entry = ImportEntry {
        favourite: Some(true),
        notes: Some("good".into()),
        started: Some(told(2024, 1, 1)),
        completed: Some(told(2024, 2, 1)),
        rewatch_count: Some(1),
        tags: vec!["mecha".into()],
        ..file()
    };
    let plan = show(None, &entry, &Choices::new());
    assert_eq!(plan.effect, Effect::Added);
    assert_eq!(plan.library, None);
    assert_eq!(plan.result, {
        let mut all = plan.file.clone();
        all.episodes = Some(12);
        all
    });
    assert_eq!(plan.result.runs, Some(2));
    assert_eq!(plan.logs, 12);
    assert!(
        plan.fields
            .iter()
            .all(|f| f.using == Side::File && !f.conflict)
    );
}

#[test]
fn a_new_title_with_no_status_is_planned_or_being_watched() {
    let status = |progress| {
        let entry = ImportEntry {
            progress,
            ..Default::default()
        };
        show(None, &entry, &Choices::new()).result.status
    };
    assert_eq!(status(None), Some(EntryStatus::Planning));
    assert_eq!(status(Some(3)), Some(EntryStatus::Watching));
}

#[test]
fn the_library_wins_a_conflict_and_the_file_fills_what_is_empty() {
    let library = held(EntryStatus::Watching, 5);
    let plan = show(Some(&library), &file(), &Choices::new());
    assert_eq!(field(&plan, PlanField::Status), Some((Side::Library, true)));
    // Further along is a conflict like any other.
    assert_eq!(
        field(&plan, PlanField::Episodes),
        Some((Side::Library, true))
    );
    assert_eq!(field(&plan, PlanField::Score), Some((Side::File, false)));
    assert_eq!(plan.effect, Effect::Changed);
    assert_eq!(plan.result.status, Some(EntryStatus::Watching));
    assert_eq!(plan.result.score, Some(80));
    assert_eq!(plan.result.episodes, Some(5));
    assert_eq!(plan.logs, 0);
}

#[test]
fn either_side_can_be_chosen_for_a_field() {
    let library = held(EntryStatus::Watching, 5);
    let choices = Choices::from([
        (PlanField::Episodes, Side::File),
        (PlanField::Score, Side::Library),
    ]);
    let plan = show(Some(&library), &file(), &choices);
    assert_eq!(plan.result.episodes, Some(12));
    assert_eq!(plan.writes.plays, Plays::Episodes((6..=12).collect()));
    assert_eq!(plan.result.score, None);
    assert_eq!(plan.result.status, Some(EntryStatus::Watching));
}

#[test]
fn a_file_that_says_less_or_the_same_offers_nothing() {
    let library = Held {
        score: Some(80),
        ..held(EntryStatus::Completed, 12)
    };
    let entry = ImportEntry {
        progress: Some(5),
        ..file()
    };
    let plan = show(Some(&library), &entry, &all(Side::File));
    assert_eq!(plan.fields, []);
    assert_eq!(plan.effect, Effect::Unchanged);
    assert_eq!(plan.writes.entry, EntryPatch::default());
}

#[test]
fn a_trashed_title_stays_there_unless_it_is_taken_out() {
    let library = Held {
        trashed: true,
        ..held(EntryStatus::Watching, 5)
    };
    // Using the file for everything else does not reach into the trash.
    let left = show(Some(&library), &file(), &all(Side::File));
    assert_eq!(left.effect, Effect::LeftInTrash);
    assert_eq!(left.writes, Writes::default());
    assert_eq!(left.fields.len(), 1);
    assert_eq!(field(&left, PlanField::Trash), Some((Side::Library, true)));

    let choices = Choices::from([(PlanField::Trash, Side::File)]);
    let restored = show(Some(&library), &file(), &choices);
    assert_eq!(restored.effect, Effect::Restored);
    assert!(restored.writes.restore);
    assert_eq!(restored.result.score, Some(80));
    assert_eq!(restored.result.status, Some(EntryStatus::Watching));
}

#[test]
fn a_date_that_contradicts_the_other_one_is_a_conflict() {
    let mut library = held(EntryStatus::Completed, 12);
    library.runs[0].completed = Some(on(2024, 1, 1));
    let entry = ImportEntry {
        started: Some(told(2024, 6, 1)),
        ..file()
    };
    let plan = show(Some(&library), &entry, &Choices::new());
    assert_eq!(
        field(&plan, PlanField::Started),
        Some((Side::Library, true))
    );
    assert_eq!(plan.result.started, None);
    // Nor can it be chosen, unless the file's finish comes with it.
    let choices = Choices::from([(PlanField::Started, Side::File)]);
    let refused = show(Some(&library), &entry, &choices);
    assert_eq!(refused.fields, plan.fields);
    assert_eq!(refused.result, plan.result);
    let both = ImportEntry {
        completed: Some(told(2024, 6, 9)),
        ..entry.clone()
    };
    let taken = show(Some(&library), &both, &all(Side::File));
    assert_eq!(taken.result.started, Some(on(2024, 6, 1)));
    assert_eq!(taken.result.completed, Some(on(2024, 6, 9)));

    library.runs[0].completed = Some(on(2024, 7, 1));
    let plan = show(Some(&library), &entry, &Choices::new());
    assert_eq!(field(&plan, PlanField::Started), Some((Side::File, false)));
    assert_eq!(plan.result.started, Some(on(2024, 6, 1)));
}

#[test]
fn rewatches_open_runs_and_the_episodes_go_in_the_last() {
    let library = held(EntryStatus::Completed, 12);
    let entry = ImportEntry {
        rewatch_count: Some(2),
        ..file()
    };
    let kept = show(Some(&library), &entry, &Choices::new());
    assert_eq!(field(&kept, PlanField::Runs), Some((Side::Library, true)));
    assert_eq!(kept.result.runs, Some(1));

    let choices = Choices::from([(PlanField::Runs, Side::File)]);
    let taken = show(Some(&library), &entry, &choices);
    assert_eq!(taken.result.runs, Some(3));
    let opened: Vec<i32> = taken.writes.new_runs.iter().map(|r| r.number).collect();
    assert_eq!(opened, [2, 3]);
    assert_eq!(taken.logs, 12);
}

#[test]
fn a_rewatch_just_begun_is_not_an_empty_library() {
    let library = Held {
        runs: vec![
            HeldRun {
                number: 1,
                started: None,
                completed: None,
            },
            HeldRun {
                number: 2,
                started: None,
                completed: None,
            },
        ],
        ever_played: true,
        ..held(EntryStatus::Watching, 0)
    };
    let plan = show(Some(&library), &file(), &Choices::new());
    assert_eq!(
        field(&plan, PlanField::Episodes),
        Some((Side::Library, true))
    );
}

#[test]
fn tags_are_only_ever_added() {
    let library = Held {
        tags: BTreeSet::from(["a".into()]),
        ..held(EntryStatus::Completed, 12)
    };
    let entry = ImportEntry {
        tags: vec!["b".into()],
        ..file()
    };
    let plan = show(Some(&library), &entry, &Choices::new());
    assert_eq!(field(&plan, PlanField::Tags), Some((Side::File, false)));
    assert_eq!(
        plan.result.tags,
        BTreeSet::from(["a".to_owned(), "b".to_owned()])
    );
    let plan = show(Some(&library), &entry, &all(Side::Library));
    assert_eq!(plan.result.tags, library.tags);
}

#[test]
fn a_movie_is_watched_once_on_the_day_it_was_finished() {
    let entry = ImportEntry {
        completed: Some(told(2024, 3, 2)),
        progress: None,
        ..file()
    };
    let movie = |choices: &Choices| plan(None, &entry, MediaKind::Movie, choices);
    let seen = movie(&Choices::new());
    assert_eq!(seen.writes.plays, Plays::Movie);
    assert_eq!(seen.result.episodes, Some(1));
    assert_eq!(
        seen.writes.watched_at.map(|t| t.date_naive()),
        Some(day(2024, 3, 2))
    );
    // Without the date, the play has no day either.
    let undated = movie(&Choices::from([(PlanField::Completed, Side::Library)]));
    assert_eq!(undated.logs, 1);
    assert_eq!(undated.writes.watched_at, None);
}

#[test]
fn a_file_whose_own_dates_are_reversed_has_neither_used() {
    let entry = ImportEntry {
        started: Some(told(2024, 3, 2)),
        completed: Some(told(2024, 3, 1)),
        ..file()
    };
    for choices in [Choices::new(), all(Side::File)] {
        let plan = show(None, &entry, &choices);
        assert_eq!((plan.result.started, plan.result.completed), (None, None));
        assert_eq!(
            field(&plan, PlanField::Started),
            Some((Side::Library, true))
        );
    }
    // Either one alone is a date like any other.
    let finish = Choices::from([(PlanField::Started, Side::Library)]);
    let plan = show(None, &entry, &finish);
    assert_eq!(plan.result.completed, Some(on(2024, 3, 1)));
}
