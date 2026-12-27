use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::entity::enums::{DatePrecision, EntryStatus, MediaKind};

/// The ids a third-party row names its title by.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ExternalIds {
    pub mal_id: Option<String>,
    pub tmdb_id: Option<String>,
    pub imdb_id: Option<String>,
    pub anilist_id: Option<String>,
    pub tvdb_id: Option<String>,
    #[serde(default)]
    pub mdl_id: Option<String>,
}

/// A list of the source's that is no status of Stacks'. What its titles
/// become is asked once for the whole list ([`ListChoice`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnmappedList {
    Undecided,
    NotInterested,
}

/// What the titles of an [`UnmappedList`] become.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListChoice {
    /// They join the library as planned.
    Planning,
    /// They go on the blocklist, and the library stays as it is.
    Blocklist,
    /// They are left out.
    SetAside,
}

/// A date a source gave, and how much of it it gave.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportDate {
    /// The first day of what is known (a month-precision date is its 1st).
    pub date: NaiveDate,
    pub precision: DatePrecision,
}

impl ImportDate {
    pub fn year(&self) -> i32 {
        chrono::Datelike::year(&self.date)
    }
}

impl std::fmt::Display for ImportDate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let format = match self.precision {
            DatePrecision::Year => "%Y",
            DatePrecision::Month => "%Y-%m",
            DatePrecision::Day => "%Y-%m-%d",
        };
        write!(f, "{}", self.date.format(format))
    }
}

/// The most episodes one row may log, so a corrupt count cannot write
/// millions of plays. A row that says more is not applied.
pub const MAX_EPISODES: i32 = 10_000;

/// The most rewatches one row may record.
pub const MAX_REWATCHES: i32 = 1_000;

/// One row of a third-party export, normalised. Stored as
/// `import_items.raw`, so the import job (and the plan worked out from it)
/// reads exactly what the parser read. The row's own words are beside
/// it in `import_items.original`, and the file itself on the `imports` row.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ImportEntry {
    /// Which importer read the row: `mal`, `tmdb` or `mdl`.
    pub source: String,
    pub external_ids: ExternalIds,
    /// The title as the source names it, for matching by title.
    #[serde(default)]
    pub title: Option<String>,
    /// Movie or show, when the source says.
    #[serde(default)]
    pub kind: Option<MediaKind>,
    /// The title's release year, when the source gives it.
    #[serde(default)]
    pub year: Option<i32>,
    /// The ISO 3166-1 code of the country it is from, when the source says.
    #[serde(default)]
    pub country: Option<String>,
    /// The title's episode count, when the source gives it.
    #[serde(default)]
    pub total_episodes: Option<i32>,
    /// A Stacks status token (see [`read_status`]), or `None`.
    pub status: Option<String>,
    /// The list it is on, when that is no status of Stacks'.
    #[serde(default)]
    pub list: Option<UnmappedList>,
    /// The numbers a source that numbers its rows gives this one: several when
    /// it lists the same row more than once.
    #[serde(default)]
    pub numbers: Vec<i32>,
    /// 0–100; `None` when the source has no score (MAL writes 0 for that).
    pub score: Option<i32>,
    /// Episodes watched (MAL), or 1 for a watched movie.
    pub progress: Option<i32>,
    /// Completed rewatches after the first watch.
    #[serde(default)]
    pub rewatch_count: Option<i32>,
    /// Whether the user is on a rewatch now.
    #[serde(default)]
    pub rewatching: bool,
    #[serde(default)]
    pub started: Option<ImportDate>,
    #[serde(default)]
    pub completed: Option<ImportDate>,
    /// The user's comments on the title.
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub favourite: Option<bool>,
    /// The user's tags on the title, each once.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Why the row cannot be applied, when the file gives something about it
    /// that cannot be read and that Stacks would otherwise have to make up
    /// (the title's status, say).
    #[serde(default)]
    pub blocked: Option<String>,
}

impl ImportEntry {
    /// Whether a MyDramaList row says a title is completed with none of it
    /// watched, as one put straight on that list does. Nothing is logged for
    /// it unless its owner says it was watched.
    pub fn none_watched(&self) -> bool {
        self.source == "mdl"
            && self.status.as_deref() == Some(EntryStatus::Completed.as_str())
            && self.progress == Some(0)
    }

    /// Why this row is not to be applied. A row stored by an earlier release
    /// may hold a status no parser gives now, or a count past what a row may
    /// log: neither is defaulted or cut short.
    pub fn refusal(&self) -> Option<String> {
        if let Some(why) = &self.blocked {
            return Some(why.clone());
        }
        if let Some(status) = &self.status
            && EntryStatus::parse(status).is_none()
        {
            return Some(format!(
                "the file's status {status:?} is not one Stacks knows"
            ));
        }
        for (what, count, max) in [
            ("episodes watched", self.progress, MAX_EPISODES),
            ("rewatches", self.rewatch_count, MAX_REWATCHES),
        ] {
            if let Some(n) = count.filter(|n| !(0..=max).contains(n)) {
                return Some(format!("{n} {what} is outside 0 to {max}"));
            }
        }
        None
    }
}

/// Where an import's rows stand. `total` is always the sum of the others:
/// no row is ever dropped.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub total: u32,
    pub matched: u32,
    pub applied: u32,
    pub set_aside: u32,
    pub unmatched: u32,
    pub failed: u32,
    /// Rows waiting for the metadata provider; the job retries them.
    pub pending_retry: u32,
}

/// Read a third-party status as one of Stacks'. A rewatch is `watching`.
/// MAL's numeric codes (1 watching, 2 completed, 3 on hold, 4 dropped, 6 plan
/// to watch) are read too. `None` for a status Stacks does not know: it is
/// never guessed.
pub fn read_status(s: &str) -> Option<EntryStatus> {
    let s = s.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    Some(match s.as_str() {
        "completed" | "finished" | "2" => EntryStatus::Completed,
        "watching" | "currently_watching" | "current" | "in_progress" | "rewatching"
        | "repeating" | "1" => EntryStatus::Watching,
        "plan_to_watch" | "planned" | "planning" | "watchlist" | "6" => EntryStatus::Planning,
        "paused" | "on_hold" | "onhold" | "hold" | "3" => EntryStatus::Paused,
        "dropped" | "4" => EntryStatus::Dropped,
        _ => return None,
    })
}

/// Read a source date that may leave its month or day out: `2024-05-17`,
/// `2024-05`, `2024`, or MAL's zero-filled `2024-05-00`, `2024-00-00`. Blank
/// and MAL's `0000-00-00` are no date; anything else that is not a date is an
/// error, never no date.
pub fn read_date(raw: &str) -> Result<Option<ImportDate>, String> {
    let raw = raw.trim();
    if matches!(raw, "" | "0000-00-00") {
        return Ok(None);
    }
    let unreadable = || "not a date like 2024-05-17, 2024-05 or 2024".to_owned();
    let mut parts = raw.split('-').map(|part| {
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse::<u32>().ok())
            .flatten()
    });
    let mut part = || parts.next().unwrap_or(Some(0));
    let (Some(year), Some(month), Some(day)) = (part(), part(), part()) else {
        return Err(unreadable());
    };
    let (month, day, precision) = match (month, day) {
        (0, 0) => (1, 1, DatePrecision::Year),
        // A day of no month: `from_ymd_opt` refuses month 0.
        (m, 0) => (m, 1, DatePrecision::Month),
        (m, d) => (m, d, DatePrecision::Day),
    };
    i32::try_from(year)
        .ok()
        .filter(|y| (1..=9999).contains(y) && parts.next().is_none())
        .and_then(|y| NaiveDate::from_ymd_opt(y, month, day))
        .map(|date| Some(ImportDate { date, precision }))
        .ok_or_else(unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_external_statuses() {
        for (raw, status) in [
            ("Completed", EntryStatus::Completed),
            ("Currently Watching", EntryStatus::Watching),
            ("Plan to Watch", EntryStatus::Planning),
            ("On-Hold", EntryStatus::Paused),
            ("Dropped", EntryStatus::Dropped),
            ("Repeating", EntryStatus::Watching),
            ("6", EntryStatus::Planning),
            ("3", EntryStatus::Paused),
        ] {
            assert_eq!(read_status(raw), Some(status), "{raw}");
        }
        for raw in ["UNRECOGNISED", "5", "reading", ""] {
            assert_eq!(read_status(raw), None, "{raw}");
        }
    }

    #[test]
    fn dates_keep_their_precision_and_an_unreadable_one_is_an_error() {
        for (raw, date, precision, shown) in [
            (
                "2024-05-17",
                (2024, 5, 17),
                DatePrecision::Day,
                "2024-05-17",
            ),
            ("2024-05-00", (2024, 5, 1), DatePrecision::Month, "2024-05"),
            ("2024-05", (2024, 5, 1), DatePrecision::Month, "2024-05"),
            ("2024-00-00", (2024, 1, 1), DatePrecision::Year, "2024"),
            ("2024", (2024, 1, 1), DatePrecision::Year, "2024"),
        ] {
            let read = read_date(raw).unwrap().unwrap();
            let (y, m, d) = date;
            assert_eq!(
                read.date,
                NaiveDate::from_ymd_opt(y, m, d).unwrap(),
                "{raw}"
            );
            assert_eq!(read.precision, precision, "{raw}");
            assert_eq!(read.to_string(), shown);
        }
        for raw in ["0000-00-00", "", "  "] {
            assert_eq!(read_date(raw), Ok(None), "{raw}");
        }
        for raw in [
            "soon",
            "2024-13-01",
            "2024-02-30",
            "2024-00-17",
            "0000-05-01",
            "2024-05-17-1",
            "2024-05-17T10:00:00Z",
            "2024--1",
            "+2024",
            "99999-01-01",
        ] {
            assert!(read_date(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_row_with_something_unreadable_or_out_of_range_is_refused() {
        let fine = ImportEntry {
            status: Some("completed".into()),
            progress: Some(MAX_EPISODES),
            rewatch_count: Some(MAX_REWATCHES),
            ..Default::default()
        };
        assert_eq!(fine.refusal(), None);
        for refused in [
            ImportEntry {
                blocked: Some("why".into()),
                ..fine.clone()
            },
            ImportEntry {
                status: Some("unrecognised".into()),
                ..fine.clone()
            },
            ImportEntry {
                progress: Some(MAX_EPISODES + 1),
                ..fine.clone()
            },
            ImportEntry {
                progress: Some(-1),
                ..fine.clone()
            },
            ImportEntry {
                rewatch_count: Some(MAX_REWATCHES + 1),
                ..fine.clone()
            },
        ] {
            assert!(refused.refusal().is_some(), "{refused:?}");
        }
    }
}
