//! Telling a later season MyDramaList lists as a title of its own.
//!
//! MyDramaList files each season of a show by itself ("A Show 2"), and TMDB
//! files them all under the show. So a row may be about season 2 of the title
//! it is matched to, and its episodes are then none of season 1's.

use chrono::Datelike;

use super::score::normalise;
use crate::entity::enums::MediaKind;
use crate::entity::media;
use crate::import_export::models::ImportEntry;
use crate::media::models::MediaWithUserState;

/// What is known of a title a row might be.
pub struct Known<'a> {
    pub kind: MediaKind,
    pub names: Vec<&'a str>,
    pub year: Option<i32>,
}

impl<'a> Known<'a> {
    pub fn catalog(title: &'a media::Model) -> Self {
        let names = [
            Some(&title.title),
            title.original_title.as_ref(),
            title.romaji_title.as_ref(),
        ];
        let names = names.into_iter().flatten().map(String::as_str);
        let others = title.alt_titles.as_array().into_iter().flatten();
        Self {
            kind: title.kind,
            names: names.chain(others.filter_map(|t| t.as_str())).collect(),
            year: title.start_date.map(|d| d.year()),
        }
    }

    pub(super) fn found(title: &'a MediaWithUserState) -> Self {
        let names = [Some(&title.title), title.original_title.as_ref()];
        Self {
            kind: title.kind,
            names: names.into_iter().flatten().map(String::as_str).collect(),
            year: title.year,
        }
    }

    fn is_named(&self, name: &str) -> bool {
        self.names.iter().any(|n| normalise(n) == normalise(name))
    }
}

/// Whether `entry` is about a later season of `title`, as far as can be told:
/// it says so by name, or it is of a later year. A title of exactly the same
/// name is the row's own, unless it began years before.
pub fn is_later_season(entry: &ImportEntry, title: &Known<'_>) -> bool {
    if entry.source != "mdl" || title.kind != MediaKind::Show {
        return false;
    }
    let named = entry.title.as_deref().unwrap_or_default();
    let later = match (entry.year, title.year) {
        (Some(row), Some(title)) => row - title,
        _ => 0,
    };
    if title.is_named(named) {
        // A year apart is one source counting from another day.
        later >= 2
    } else {
        later >= 1 || base_of(named).is_some()
    }
}

/// The name to look for besides the row's own, among what was `found` for it:
/// the show's, for a later season TMDB has no title of its own for.
pub(super) fn show_to_find(entry: &ImportEntry, found: &[MediaWithUserState]) -> Option<String> {
    let named = entry.title.as_deref().filter(|_| entry.source == "mdl")?;
    let own = found.iter().any(|item| Known::found(item).is_named(named));
    base_of(named).filter(|_| !own)
}

/// The show's own name in the name of a later season of it: "A Show 2",
/// "A Show Season 2: Subtitle", "A Show 2nd Season", "A Show II". `None` for
/// a name that says no such thing.
pub fn base_of(name: &str) -> Option<String> {
    let before_colon = name.split(':').next().unwrap_or(name);
    [name, before_colon].into_iter().find_map(|part| {
        let words = normalise(part);
        let words: Vec<&str> = words.split(' ').collect();
        let base = (1..words.len()).find(|at| {
            let last = at + 1 == words.len();
            match words[*at] {
                "season" | "part" | "series" => words.get(at + 1).is_some_and(|n| later_number(n)),
                word if last => {
                    later_number(word) || word.strip_prefix('s').is_some_and(later_number)
                }
                word => {
                    words[at + 1] == "season"
                        && ["nd", "rd", "th"]
                            .iter()
                            .any(|end| word.strip_suffix(end).is_some_and(later_number))
                }
            }
        })?;
        Some(words[..base].join(" "))
    })
}

/// Whether `word` numbers a second season or a later one. A number that is
/// more than any season's is part of a name ("Winter 1950").
fn later_number(word: &str) -> bool {
    const ROMAN: [&str; 6] = ["ii", "iii", "iv", "v", "vi", "vii"];
    ROMAN.contains(&word)
        || (!word.starts_with('0') && word.parse::<u8>().is_ok_and(|n| (2..=19).contains(&n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_season_is_told_by_its_name() {
        for (name, base) in [
            ("Paper Lanterns 2", "paper lanterns"),
            ("Paper Lanterns Season 3", "paper lanterns"),
            ("Paper Lanterns Season 2: The Fire", "paper lanterns"),
            ("Paper Lanterns 2: The Fire", "paper lanterns"),
            ("Paper Lanterns 2nd Season", "paper lanterns"),
            ("Paper Lanterns Part 2", "paper lanterns"),
            ("Paper Lanterns II", "paper lanterns"),
            ("Paper Lanterns S2", "paper lanterns"),
        ] {
            assert_eq!(base_of(name).as_deref(), Some(base), "{name}");
        }
        for name in [
            "Paper Lanterns",
            "Lanterns 1988",
            "Lanterns 020",
            "Lanterns Season 1",
            "2",
            "Two Lanterns",
            "",
        ] {
            assert_eq!(base_of(name), None, "{name}");
        }
    }

    #[test]
    fn a_row_of_a_later_season_is_not_its_show() {
        let row = |title: &str, year| ImportEntry {
            source: "mdl".into(),
            title: Some(title.into()),
            year: Some(year),
            ..Default::default()
        };
        let show = |names, kind| Known {
            kind,
            names,
            year: Some(2020),
        };
        let lanterns = show(vec!["Paper Lanterns", "종이등"], MediaKind::Show);
        assert!(!is_later_season(&row("Paper Lanterns", 2020), &lanterns));
        assert!(!is_later_season(&row("Paper Lanterns!", 2021), &lanterns));
        assert!(!is_later_season(&row("Lanterns of Paper", 2020), &lanterns));
        assert!(is_later_season(&row("Paper Lanterns", 2023), &lanterns));
        assert!(is_later_season(&row("Paper Lanterns 2", 2020), &lanterns));
        assert!(is_later_season(&row("The Fire", 2022), &lanterns));
        // TMDB has it as a title of its own.
        let second = show(vec!["Paper Lanterns 2"], MediaKind::Show);
        assert!(!is_later_season(&row("Paper Lanterns 2", 2020), &second));
        // A film is not a season.
        let film = show(vec!["Paper Lanterns"], MediaKind::Movie);
        assert!(!is_later_season(&row("Paper Lanterns 2", 2022), &film));
        let mal = ImportEntry {
            source: "mal".into(),
            ..row("Paper Lanterns 2", 2022)
        };
        assert!(!is_later_season(&mal, &lanterns));
    }
}
