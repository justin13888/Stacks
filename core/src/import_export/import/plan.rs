//! What adopting one import row does, worked out before anything is written.
//!
//! [`plan`] is a pure function of what the library holds for the row's title
//! ([`Held`]), what the file says ([`ImportEntry`]) and what the user chose
//! ([`Choices`]). The page shows its [`Plan`], and adoption writes exactly
//! that plan ([`super::apply`]) after checking that the library still holds
//! what the plan was worked out from. So the two cannot disagree.
//!
//! Field by field:
//!
//! - what the library lacks, the file fills in;
//! - where both say something different, that is a conflict and the library
//!   wins. A file that is only further along is a conflict too;
//! - either can be switched ([`Side`]).
//!
//! The one choice not taken is a date that would leave the first run finished
//! before it started.
//!
//! A title in the trash stays there, untouched, unless the user takes it out
//! ([`PlanField::Trash`]). A run, a play and a tag are only ever added, so a
//! file that says less than the library has nothing to offer there.
//!
//! What the file's facts become:
//!
//! - run 1 carries the start and finish dates, at the precision the source
//!   gave them, and one further run is opened per rewatch;
//! - the episodes watched (1 to the count, in season 1: AniList numbers
//!   episodes absolutely), or the watched movie, are plays in the current
//!   run. An episode's day is not known, so it is not invented.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use sea_orm::prelude::DateTimeWithTimeZone;
use serde::{Deserialize, Serialize};

use crate::entity::enums::{DatePrecision, EntryStatus, MediaKind};
use crate::import_export::models::{ImportDate, ImportEntry};
use crate::library::patch::check_run_order;
use crate::library::{EntryPatch, RunDate, RunPatch};
use crate::patch::Patch;

/// A part of a library entry a row can fill in or change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanField {
    /// Whether an entry in the trash comes back out.
    Trash,
    Status,
    Score,
    Favourite,
    Notes,
    /// The first run's start.
    Started,
    /// The first run's finish.
    Completed,
    /// How many times the title was begun: the first watch and its rewatches.
    Runs,
    /// The episodes, or the movie, watched in the current run.
    Episodes,
    Tags,
}

impl PlanField {
    /// Every field but [`Trash`](Self::Trash), which is only ever switched by
    /// name.
    pub const VALUES: [Self; 9] = [
        Self::Status,
        Self::Score,
        Self::Favourite,
        Self::Notes,
        Self::Started,
        Self::Completed,
        Self::Runs,
        Self::Episodes,
        Self::Tags,
    ];
}

/// Whose value a field gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Library,
    File,
}

/// The fields the user decided. The others follow the rule.
pub type Choices = BTreeMap<PlanField, Side>;

/// A run the library holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRun {
    pub number: i32,
    pub started: Option<RunDate>,
    pub completed: Option<RunDate>,
}

/// Everything the library holds for a title that a plan depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub trashed: bool,
    pub status: EntryStatus,
    pub score: Option<i16>,
    pub favourite: bool,
    pub notes: Option<String>,
    /// In order; the last is the current one.
    pub runs: Vec<HeldRun>,
    /// The `(season, episode)`s with a live play in the current run.
    pub watched: BTreeSet<(i32, i32)>,
    /// Whether the current run has a live play.
    pub played: bool,
    /// Whether any run has one.
    pub ever_played: bool,
    pub tags: BTreeSet<String>,
}

/// What the library held for a row's title when its plan was worked out, as
/// `import_items.snapshot` stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at: DateTime<Utc>,
    /// Whether it replaced one the library had moved on from, which stopped
    /// an adoption.
    #[serde(default)]
    pub refreshed: bool,
    /// `None` when the title was not in the library, nor in its trash.
    pub held: Option<Held>,
}

/// A title's values on one side of a plan. `None` says nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Values {
    pub status: Option<EntryStatus>,
    pub score: Option<i16>,
    pub favourite: Option<bool>,
    pub notes: Option<String>,
    pub started: Option<RunDate>,
    pub completed: Option<RunDate>,
    pub runs: Option<i32>,
    /// Episodes watched in the current run; 1 for a watched movie.
    pub episodes: Option<i32>,
    pub tags: BTreeSet<String>,
}

/// A field on which the file offers something the library does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldPlan {
    pub field: PlanField,
    pub using: Side,
    /// The library says otherwise, rather than nothing.
    pub conflict: bool,
}

/// What adopting a row does to the title as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The title joins the library.
    Added,
    /// It comes out of the trash.
    Restored,
    Changed,
    Unchanged,
    /// It is in the trash and stays there.
    LeftInTrash,
}

/// What adopting one row does.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub effect: Effect,
    /// `None` when the title is not in the library, nor in its trash.
    pub library: Option<Values>,
    pub file: Values,
    /// What the title holds once the plan is adopted.
    pub result: Values,
    /// The fields the file has something to offer on, decided one way or the
    /// other. For a title left in the trash, that is only the trash.
    pub fields: Vec<FieldPlan>,
    /// Episodes (or the movie) adopting it logs.
    pub logs: usize,
    pub(super) writes: Writes,
}

/// The writes a plan comes to ([`super::apply`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Writes {
    /// Create the entry with the plan's result.
    pub create: bool,
    pub restore: bool,
    /// What changes on the entry there is.
    pub entry: EntryPatch,
    /// The first run's dates, when there is a first run already.
    pub first_run: RunPatch,
    pub new_runs: Vec<HeldRun>,
    pub plays: Plays,
    pub watched_at: Option<DateTimeWithTimeZone>,
    pub tags: Vec<String>,
}

/// The plays to log in the current run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum Plays {
    #[default]
    None,
    Movie,
    /// These episodes of season 1.
    Episodes(Vec<i32>),
}

impl Plays {
    fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Movie => 1,
            Self::Episodes(numbers) => numbers.len(),
        }
    }
}

impl Held {
    fn values(&self) -> Values {
        let first = self.runs.first();
        Values {
            status: Some(self.status),
            score: self.score,
            favourite: Some(self.favourite),
            notes: self.notes.clone(),
            started: first.and_then(|r| r.started),
            completed: first.and_then(|r| r.completed),
            runs: Some(self.run_count()),
            episodes: Some(self.episodes()),
            tags: self.tags.clone(),
        }
    }

    /// Runs are numbered from 1 and never removed.
    fn run_count(&self) -> i32 {
        self.runs.last().map_or(0, |r| r.number)
    }

    fn episodes(&self) -> i32 {
        if self.watched.is_empty() {
            i32::from(self.played)
        } else {
            i32::try_from(self.watched.len()).unwrap_or(i32::MAX)
        }
    }
}

fn run_date(d: ImportDate) -> RunDate {
    RunDate {
        date: d.date,
        precision: d.precision,
    }
}

/// What the file says about a title of `kind`.
fn file_values(entry: &ImportEntry, kind: MediaKind) -> Values {
    let status = entry.status.as_deref().and_then(EntryStatus::parse);
    let progress = entry.progress.unwrap_or(0);
    let rewatches = entry.rewatch_count.unwrap_or(0);
    // Whether it says the title was watched at all, which is what opens a run.
    let begun = progress > 0
        || entry.started.is_some()
        || entry.completed.is_some()
        || rewatches > 0
        || !matches!(status, None | Some(EntryStatus::Planning));
    let episodes = match kind {
        MediaKind::Movie if progress > 0 || status == Some(EntryStatus::Completed) => Some(1),
        _ => entry.progress,
    };
    Values {
        status,
        score: entry.score.and_then(|s| i16::try_from(s).ok()),
        favourite: entry.favourite,
        notes: entry.notes.clone(),
        started: entry.started.map(run_date),
        completed: entry.completed.map(run_date),
        runs: begun.then(|| 1 + rewatches + i32::from(entry.rewatching)),
        episodes,
        tags: entry.tags.iter().cloned().collect(),
    }
}

/// Decides the fields one by one, keeping what it decided.
struct Decider<'a> {
    choices: &'a Choices,
    fields: Vec<FieldPlan>,
}

impl Decider<'_> {
    /// Whether the file's value is used for a field it `offers` something
    /// on, where the library is `empty` or not.
    fn takes(&mut self, field: PlanField, offers: bool, empty: bool) -> bool {
        if !offers {
            return false;
        }
        let rule = if empty { Side::File } else { Side::Library };
        let using = self.choices.get(&field).copied().unwrap_or(rule);
        self.fields.push(FieldPlan {
            field,
            using,
            conflict: !empty,
        });
        using == Side::File
    }

    /// The file's dates that were chosen, unless one of them does not fit
    /// the library's other one: no change to a run may leave it finished
    /// before it started, so the library then keeps both.
    fn in_order(
        &mut self,
        library: &Values,
        started: Option<RunDate>,
        completed: Option<RunDate>,
    ) -> (Option<RunDate>, Option<RunDate>) {
        let mixed = started.is_some() != completed.is_some();
        let run = (started.or(library.started), completed.or(library.completed));
        if !mixed || check_run_order(run.0, run.1).is_ok() {
            return (started, completed);
        }
        for f in &mut self.fields {
            if matches!(f.field, PlanField::Started | PlanField::Completed) {
                f.using = Side::Library;
                f.conflict = true;
            }
        }
        (None, None)
    }

    /// The file's value of a field, if it is to replace the library's.
    fn value<T: PartialEq + Clone>(
        &mut self,
        field: PlanField,
        library: Option<&T>,
        file: Option<&T>,
        fits: bool,
    ) -> Option<T> {
        let offers = file.is_some() && file != library;
        self.takes(field, offers, library.is_none() && fits)
            .then(|| file.cloned())
            .flatten()
    }
}

fn set<T>(value: Option<T>) -> Patch<T> {
    value.map_or(Patch::Absent, Patch::Value)
}

/// Work out what adopting `entry`, matched to a title of `kind`, does to a
/// library that holds `held` for it, under the user's `choices`.
pub fn plan(held: Option<&Held>, entry: &ImportEntry, kind: MediaKind, choices: &Choices) -> Plan {
    let file = file_values(entry, kind);
    let library = held.map(Held::values);
    let mut decider = Decider {
        choices,
        fields: Vec::new(),
    };
    let restore = held.is_some_and(|h| h.trashed);
    if restore
        && !decider.takes(PlanField::Trash, true, false)
        && let Some(library) = &library
    {
        return Plan {
            effect: Effect::LeftInTrash,
            result: library.clone(),
            library: Some(library.clone()),
            file,
            fields: decider.fields,
            logs: 0,
            writes: Writes::default(),
        };
    }
    let has = library.clone().unwrap_or_default();

    let status = if held.is_some() {
        decider.value(
            PlanField::Status,
            has.status.as_ref(),
            file.status.as_ref(),
            true,
        )
    } else {
        // A new entry has some status, so there is nothing to choose.
        file.status
    };
    let score = decider.value(
        PlanField::Score,
        has.score.as_ref(),
        file.score.as_ref(),
        true,
    );
    let favourite = {
        let was = has.favourite.unwrap_or(false);
        let offers = file.favourite.is_some_and(|f| f != was);
        decider
            .takes(PlanField::Favourite, offers, !was)
            .then_some(!was)
    };
    let notes = decider.value(
        PlanField::Notes,
        has.notes.as_ref(),
        file.notes.as_ref(),
        true,
    );

    // A date the library lacks, but that contradicts the one it has, is not
    // simply filled in.
    let starts_in_order = check_run_order(file.started, has.completed).is_ok();
    let ends_in_order = check_run_order(has.started, file.completed).is_ok();
    let started = decider.value(
        PlanField::Started,
        has.started.as_ref(),
        file.started.as_ref(),
        starts_in_order,
    );
    let completed = decider.value(
        PlanField::Completed,
        has.completed.as_ref(),
        file.completed.as_ref(),
        ends_in_order,
    );
    let (started, completed) = decider.in_order(&has, started, completed);

    // Runs, then the plays of the one that ends up current.
    let runs_held = has.runs.unwrap_or(0);
    let runs_told = file.runs.unwrap_or(0);
    let mut runs = runs_held;
    if decider.takes(PlanField::Runs, runs_told > runs_held, runs_held == 0) {
        runs = runs_told;
    }
    let same_run = runs == runs_held && runs_held > 0;
    let offered = match kind {
        MediaKind::Movie => {
            let seen = file.episodes.unwrap_or(0) > 0;
            let already = same_run && held.is_some_and(|h| h.played);
            if seen && !already {
                Plays::Movie
            } else {
                Plays::None
            }
        }
        MediaKind::Show => {
            let missing: Vec<i32> = (1..=file.episodes.unwrap_or(0))
                .filter(|n| !same_run || held.is_none_or(|h| !h.watched.contains(&(1, *n))))
                .collect();
            if missing.is_empty() {
                Plays::None
            } else {
                Plays::Episodes(missing)
            }
        }
    };
    let unseen = !same_run || held.is_none_or(|h| !h.ever_played);
    let plays = if decider.takes(PlanField::Episodes, offered != Plays::None, unseen) {
        offered
    } else {
        Plays::None
    };
    // A date or a play needs a run to be in.
    if runs == 0 && (started.is_some() || completed.is_some() || plays != Plays::None) {
        runs = 1;
    }
    let new_runs = (runs_held + 1..=runs)
        .map(|number| HeldRun {
            number,
            started: started.filter(|_| number == 1),
            completed: completed.filter(|_| number == 1),
        })
        .collect();

    let tags: Vec<String> = file.tags.difference(&has.tags).cloned().collect();
    let tags = if decider.takes(PlanField::Tags, !tags.is_empty(), true) {
        tags
    } else {
        Vec::new()
    };

    let logs = plays.len();
    let entry_status = status.or(has.status).unwrap_or(if logs > 0 {
        EntryStatus::Watching
    } else {
        EntryStatus::Planning
    });
    let result = Values {
        status: Some(entry_status),
        score: score.or(has.score),
        favourite: Some(favourite.or(has.favourite).unwrap_or(false)),
        notes: notes.clone().or(has.notes),
        started: started.or(has.started),
        completed: completed.or(has.completed),
        runs: Some(runs),
        episodes: Some(
            i32::try_from(logs).unwrap_or(i32::MAX)
                + has.episodes.filter(|_| same_run).unwrap_or(0),
        ),
        tags: has.tags.iter().chain(&tags).cloned().collect(),
    };
    // A movie watched on a known day is dated, unless the library's finish
    // was kept over that day.
    let finished = file.completed.filter(|d| Some(*d) == result.completed);
    let watched_at = finished
        .filter(|d| kind == MediaKind::Movie && d.precision == DatePrecision::Day)
        .and_then(|d| d.date.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc().into());
    let writes = Writes {
        create: held.is_none(),
        restore,
        entry: EntryPatch {
            status,
            score: set(score),
            favourite,
            notes: set(notes),
        },
        first_run: RunPatch {
            started: set(started),
            completed: set(completed),
        },
        new_runs,
        plays,
        watched_at,
        tags,
    };
    let effect = if writes.create {
        Effect::Added
    } else if restore {
        Effect::Restored
    } else if library.as_ref() == Some(&result) {
        Effect::Unchanged
    } else {
        Effect::Changed
    };
    Plan {
        effect,
        library,
        file,
        result,
        fields: decider.fields,
        logs,
        writes,
    }
}

#[cfg(test)]
mod tests;
