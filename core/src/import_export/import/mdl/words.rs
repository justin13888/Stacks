//! The words MyDramaList fills its columns with.

use crate::entity::enums::{EntryStatus, MediaKind};
use crate::import_export::import::report::Read;
use crate::import_export::models::{MAX_EPISODES, UnmappedList};

/// The list a title is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Entry(EntryStatus),
    /// One Stacks has nothing like.
    Unmapped(UnmappedList),
}

/// The value `text` names in a table of them, whatever its case.
fn named<T: Copy>(text: &str, table: &[(&str, T)]) -> Option<T> {
    let found = table.iter().find(|(n, _)| n.eq_ignore_ascii_case(text));
    found.map(|(_, value)| *value)
}

pub(super) fn status(text: &str) -> Option<Status> {
    use Status::{Entry, Unmapped};
    named(
        text,
        &[
            ("Watching", Entry(EntryStatus::Watching)),
            ("Currently Watching", Entry(EntryStatus::Watching)),
            ("Completed", Entry(EntryStatus::Completed)),
            ("On Hold", Entry(EntryStatus::Paused)),
            ("On-Hold", Entry(EntryStatus::Paused)),
            ("Dropped", Entry(EntryStatus::Dropped)),
            ("Plan to Watch", Entry(EntryStatus::Planning)),
            ("Undecided", Unmapped(UnmappedList::Undecided)),
            ("Not Interested", Unmapped(UnmappedList::NotInterested)),
        ],
    )
}

/// A country's ISO 3166-1 code, as TMDB gives a title's.
pub(super) fn country(text: &str) -> Option<&'static str> {
    named(
        text,
        &[
            ("South Korea", "KR"),
            ("Japan", "JP"),
            ("China", "CN"),
            ("Taiwan", "TW"),
            ("Hong Kong", "HK"),
            ("Thailand", "TH"),
            ("Philippines", "PH"),
            ("Singapore", "SG"),
            ("Malaysia", "MY"),
            ("Indonesia", "ID"),
            ("Vietnam", "VN"),
            ("Cambodia", "KH"),
            ("Laos", "LA"),
            ("Myanmar", "MM"),
            ("Mongolia", "MN"),
            ("Macau", "MO"),
            ("North Korea", "KP"),
            ("India", "IN"),
            ("United States", "US"),
            ("United Kingdom", "GB"),
            ("Canada", "CA"),
            ("Australia", "AU"),
            ("New Zealand", "NZ"),
            ("France", "FR"),
            ("Germany", "DE"),
            ("Italy", "IT"),
            ("Spain", "ES"),
            ("Turkey", "TR"),
        ],
    )
}

/// Movie or show; a special may be filed as either, so it is known but says
/// neither.
pub(super) fn kind(text: &str) -> Option<Option<MediaKind>> {
    named(
        text,
        &[
            ("Drama", Some(MediaKind::Show)),
            ("TV Show", Some(MediaKind::Show)),
            ("Movie", Some(MediaKind::Movie)),
            ("Special", None),
            ("Drama Special", None),
        ],
    )
}

/// `0000`, as a title not dated yet has, and `TBA` are no year.
pub(super) fn year(text: &str) -> Read<i32> {
    if matches!(text, "" | "0000" | "TBA") {
        return Ok(None);
    }
    digits(text)
        .filter(|y| text.len() == 4 && (1880..=2200).contains(y))
        .map(Some)
        .ok_or_else(|| "not a year".into())
}

/// A score out of 10, on Stacks' scale to 100; `0.0`, which is none, is 0.
pub(super) fn score(text: &str) -> Read<i32> {
    let (whole, tenth) = text.split_once('.').unwrap_or((text, "0"));
    digits(whole)
        .zip(digits(tenth).filter(|_| tenth.len() == 1))
        .map(|(whole, tenth)| whole.saturating_mul(10).saturating_add(tenth))
        .filter(|n| *n <= 100)
        .map(Some)
        .ok_or_else(|| "not a score from 0 to 10".into())
}

/// Episodes watched, and how many there are when that is known (`?` is not).
/// `None` for text that is no progress at all.
pub(super) fn progress(text: &str) -> Option<Result<(i32, Option<i32>), String>> {
    let (watched, total) = text.split_once('/')?;
    let number = |raw: &str| {
        raw.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| raw.parse::<i32>().unwrap_or(i32::MAX))
            .filter(|_| !raw.is_empty())
    };
    let watched = number(watched.trim())?;
    let total = match total.trim() {
        "?" => None,
        total => Some(number(total)?),
    };
    if watched.max(total.unwrap_or(0)) > MAX_EPISODES {
        return Some(Err(format!("more than {MAX_EPISODES} episodes")));
    }
    // A total of 0 is not known either.
    let total = total.filter(|n| *n > 0);
    if total.is_some_and(|total| watched > total) {
        return Some(Err("more episodes watched than there are".into()));
    }
    Some(Ok((watched, total)))
}

/// A number written in digits alone.
fn digits(text: &str) -> Option<i32> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}
