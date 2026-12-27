//! TMDB exports, as JSON.
//!
//! Three shapes are read:
//!
//! 1. **An account dump**: an object keyed by the TMDB account endpoint each
//!    list came from — `rated/movies`, `rated/tv`, `watchlist/movies`,
//!    `watchlist/tv`, `favorite/movies`, `favorite/tv` — each holding that
//!    endpoint's response page, or an array of its pages. This is what
//!    saving the responses of TMDB's v3 (`/account/{id}/rated/movies`, …)
//!    or v4 (`/account/{id}/movie/rated`, …) account API produces.
//! 2. **Response pages on their own**: one `{"page", "results": [...]}`
//!    object, or an array of them. Without the endpoint's name, a result
//!    with a rating is read as rated and one without as on the watchlist.
//! 3. **The loose array** earlier Stacks releases read:
//!    `[{"tmdb_id", "title", "media_type", "status", "rating"}]`.
//!
//! A result names its kind by `media_type`, or by having a `title` (a movie)
//! or a `name` (a show). Ratings (v3 `rating`, v4 `account_rating.value`)
//! are out of 10 and become 0–100 scores. A rated title is `completed`, a
//! watchlisted one `planning`, and a favourite carries the favourite flag;
//! a title on several lists is one row combining them.
//!
//! The tables below say what each field TMDB writes is to Stacks; one in no
//! table, a value its field cannot hold, or one another list contradicts is
//! unexpected ([`super::report`]). A list whose `total_pages` says it has
//! pages the file does not is refused.

use std::collections::BTreeMap;

use crate::entity::enums::{EntryStatus, MediaKind};
use crate::import_export::error::ImportExportError;
use crate::import_export::import::fields::{self, Field, Key, Table, Value};
use crate::import_export::import::json::{self, Json};
use crate::import_export::import::mal::agrees;
use crate::import_export::import::report::{Fate, Ledger, Parsed, ParsedRow, Read};
use crate::import_export::models::ImportEntry;

/// A result of a list endpoint. `account_rating` is read on its own.
const RESULT: &Table = &[
    ("id", Key::Id),
    ("media_type", Key::Kind),
    ("title", Key::Title),
    ("name", Key::Title),
    ("release_date", Key::Released),
    ("first_air_date", Key::Released),
    ("rating", Key::TmdbRating),
    ("adult", Key::NoPlace),
    ("backdrop_path", Key::NoPlace),
    ("genre_ids", Key::NoPlace),
    ("original_language", Key::NoPlace),
    ("original_title", Key::NoPlace),
    ("original_name", Key::NoPlace),
    ("origin_country", Key::NoPlace),
    ("overview", Key::NoPlace),
    ("popularity", Key::NoPlace),
    ("poster_path", Key::NoPlace),
    ("video", Key::NoPlace),
    ("vote_average", Key::NoPlace),
    ("vote_count", Key::NoPlace),
];

/// v4's rating of a result.
const ACCOUNT_RATING: &Table = &[("value", Key::TmdbRating), ("created_at", Key::NoPlace)];

/// An entry of the loose array.
const LOOSE: &Table = &[
    ("tmdb_id", Key::Id),
    ("title", Key::Title),
    ("media_type", Key::Kind),
    ("status", Key::Status),
    ("rating", Key::TmdbRating),
];

/// The list a result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Rated,
    Watchlist,
    Favourite,
}

/// The endpoint names an account dump is keyed by, and what each one is.
const ENDPOINTS: &[(&str, List, MediaKind)] = &[
    ("rated/movies", List::Rated, MediaKind::Movie),
    ("rated/tv", List::Rated, MediaKind::Show),
    ("watchlist/movies", List::Watchlist, MediaKind::Movie),
    ("watchlist/tv", List::Watchlist, MediaKind::Show),
    ("favorite/movies", List::Favourite, MediaKind::Movie),
    ("favorite/tv", List::Favourite, MediaKind::Show),
];

fn refuse(why: impl std::fmt::Display) -> ImportExportError {
    ImportExportError::ParseError(format!("TMDB JSON: {why}"))
}

const UNKNOWN_SHAPE: &str = "not a TMDB account dump, response page or Stacks TMDB array";

fn new_entry() -> ImportEntry {
    ImportEntry {
        source: "tmdb".into(),
        ..Default::default()
    }
}

/// Parse a TMDB JSON export, in any shape [the module](self) lists.
pub fn parse_tmdb_json(data: &[u8]) -> Result<Parsed, ImportExportError> {
    let doc = json::document(data, "TMDB JSON")?;
    let whole = Field {
        name: String::new(),
        path: "$".into(),
        value: doc,
    };
    let mut lists = Lists::default();
    if doc.has("results") {
        lists.pages(vec![whole], None)?;
    } else if let Some(members) = doc.members("$") {
        lists.dump(members)?;
    } else {
        let elements = doc.elements("$").ok_or_else(|| refuse(UNKNOWN_SHAPE))?;
        if elements.is_empty() {
            lists.ledger.record(None, "$", doc.raw(), Fate::Mapped);
        } else if elements.iter().any(|e| e.value.has("results")) {
            lists.pages(elements, None)?;
        } else if elements.iter().any(|e| e.value.has("tmdb_id")) {
            return loose(elements);
        } else {
            return Err(refuse(UNKNOWN_SHAPE));
        }
    }
    lists.finish()
}

fn loose(elements: Vec<Field<Json<'_>>>) -> Result<Parsed, ImportExportError> {
    let mut ledger = Ledger::default();
    let mut rows = Vec::new();
    for element in elements {
        let row = Some(rows.len());
        let Some(members) = entry_members(&mut ledger, row, &element) else {
            continue;
        };
        let mut entry = new_entry();
        fields::read(&mut ledger, row, members, LOOSE, &mut entry);
        rows.push(ParsedRow {
            entry,
            original: element.value.raw(),
        });
    }
    Ok(Parsed {
        rows,
        parts: ledger.finish()?,
    })
}

/// The members of an array's element that is a row; one that is no object is
/// recorded as unexpected, and is none.
fn entry_members<'a>(
    ledger: &mut Ledger,
    row: Option<usize>,
    element: &Field<Json<'a>>,
) -> Option<Vec<Field<Json<'a>>>> {
    let raw = || element.value.raw();
    let members = element.value.members(&element.path);
    match &members {
        None => ledger.unexpected(None, &element.path, raw(), "not an entry of a list"),
        Some(m) if m.is_empty() => ledger.record(row, &element.path, raw(), Fate::Mapped),
        Some(_) => {}
    }
    members
}

/// Which title a result is: its kind, its id, and its own number when it has
/// no id to share a row by.
type TitleKey = (&'static str, u64, usize);

/// The lists of a file being read. Parts are recorded under the number of
/// the result they belong to, and [`Lists::finish`] gives them its row.
#[derive(Default)]
struct Lists {
    ledger: Ledger,
    /// Rows by title, so a title on several lists is one row.
    rows: BTreeMap<TitleKey, ParsedRow>,
    /// The title each result is.
    results: Vec<TitleKey>,
}

/// What a page says of itself: the fields, and what they read as.
#[derive(Default)]
struct Page<'a> {
    number: Option<i64>,
    total_pages: Option<i64>,
    total_results: Option<(Field<Json<'a>>, Read<i64>)>,
    holds: usize,
}

impl Lists {
    /// An account dump: each endpoint's pages.
    fn dump(&mut self, members: Vec<Field<Json<'_>>>) -> Result<(), ImportExportError> {
        let endpoint = |name: &str| ENDPOINTS.iter().find(|(k, ..)| *k == name);
        if !members.iter().any(|m| endpoint(&m.name).is_some()) {
            let known: Vec<_> = ENDPOINTS.iter().map(|(k, ..)| *k).collect();
            let found: Vec<_> = members.iter().map(|m| format!("{:?}", m.name)).collect();
            return Err(refuse(format!(
                "{UNKNOWN_SHAPE}: it holds {}; expected one of {}",
                if found.is_empty() {
                    "nothing".into()
                } else {
                    found.join(", ")
                },
                known.join(", ")
            )));
        }
        let mut members = fields::once_each(&mut self.ledger, None, members);
        members.sort_by(|a, b| a.name.cmp(&b.name));
        for field in members {
            let Some((_, list, kind)) = endpoint(&field.name) else {
                fields::set_aside(&mut self.ledger, None, &field, false);
                continue;
            };
            let pages = if field.value.members("").is_some() {
                vec![field]
            } else {
                json::listed(&mut self.ledger, None, &field)
            };
            self.pages(pages, Some((*list, *kind)))?;
        }
        Ok(())
    }

    /// The pages of one endpoint, or, without its name, of any.
    fn pages(
        &mut self,
        pages: Vec<Field<Json<'_>>>,
        list: Option<(List, MediaKind)>,
    ) -> Result<(), ImportExportError> {
        let mut read = Vec::new();
        for page in pages {
            read.extend(self.page(page, list)?);
        }
        self.check_pages(read)
    }

    fn page<'a>(
        &mut self,
        page: Field<Json<'a>>,
        list: Option<(List, MediaKind)>,
    ) -> Result<Option<Page<'a>>, ImportExportError> {
        let Some(members) = page
            .value
            .members(&page.path)
            .filter(|_| page.value.has("results"))
        else {
            self.ledger
                .unexpected(None, &page.path, page.value.raw(), "not a page of a list");
            return Ok(None);
        };
        let mut about = Page::default();
        for field in fields::once_each(&mut self.ledger, None, members) {
            let number =
                |field: &Field<Json<'_>>| fields::whole(&field.value, 0..=i64::from(i32::MAX));
            match field.name.as_str() {
                "results" => {
                    if field.value.elements("").is_none() {
                        return Err(refuse(format!("{} is not a list", field.path)));
                    }
                    for result in json::listed(&mut self.ledger, None, &field) {
                        about.holds += 1;
                        self.result(&result, list);
                    }
                }
                "page" => {
                    let n = number(&field);
                    about.number = fields::take(&mut self.ledger, None, &field, n);
                }
                "total_pages" => {
                    let n = number(&field);
                    about.total_pages = fields::take(&mut self.ledger, None, &field, n);
                }
                "total_results" => {
                    let n = number(&field);
                    about.total_results = Some((field, n));
                }
                _ => fields::set_aside(&mut self.ledger, None, &field, false),
            }
        }
        Ok(Some(about))
    }

    /// Refuse a list that lacks a page it says it has, and check the results
    /// it says it holds. Pages without an endpoint's name may be of several
    /// lists, told apart by how many pages each says it has; lists that say
    /// the same have to have each page as often.
    fn check_pages(&mut self, pages: Vec<Page<'_>>) -> Result<(), ImportExportError> {
        let mut lists: BTreeMap<i64, Vec<Page<'_>>> = BTreeMap::new();
        for page in pages {
            // A page that does not say how many there are is at least the
            // last of its own.
            let total = page.total_pages.or(page.number).unwrap_or(1).max(1);
            lists.entry(total).or_default().push(page);
        }
        for (total, pages) in lists {
            let mut held: BTreeMap<i64, usize> = BTreeMap::new();
            for page in &pages {
                *held.entry(page.number.unwrap_or(1)).or_default() += 1;
            }
            let most = held.values().copied().max().unwrap_or(1);
            // Ends at the first page missing, so within the pages there are.
            let missing = (1..=total).find(|n| held.get(n).copied().unwrap_or(0) < most);
            if let Some(n) = missing {
                return Err(refuse(format!(
                    "page {n} of a list of {total} pages is missing; save every page and upload \
                     them together, as one array"
                )));
            }
            let holds: usize = pages.iter().map(|p| p.holds).sum();
            for page in pages {
                if let Some((field, says)) = page.total_results {
                    // Lists that cannot be told apart cannot be counted.
                    let says = if most == 1 {
                        says.and_then(|n| agrees(n, holds, "results of this list"))
                    } else {
                        says
                    };
                    fields::take(&mut self.ledger, None, &field, says);
                }
            }
        }
        Ok(())
    }

    /// One result of `list`, or of a list the file does not name.
    fn result(&mut self, element: &Field<Json<'_>>, list: Option<(List, MediaKind)>) {
        let n = Some(self.results.len());
        let Some(members) = entry_members(&mut self.ledger, n, element) else {
            return;
        };
        let given = |name: &str| {
            members
                .iter()
                .any(|m| m.name == name && !m.value.is_blank())
        };
        let kind = list.map(|(_, kind)| kind).or_else(|| {
            // Only a result that does not name its kind is told by its title.
            match (given("media_type"), given("title"), given("name")) {
                (false, true, _) => Some(MediaKind::Movie),
                (false, false, true) => Some(MediaKind::Show),
                _ => None,
            }
        });
        let list = match list {
            Some((list, _)) => list,
            None if given("rating") || given("account_rating") => List::Rated,
            None => List::Watchlist,
        };

        // Read once on its own to learn which title it is, then into that
        // title's row, where whatever an earlier list said otherwise shows.
        let alone = ImportEntry {
            kind,
            ..new_entry()
        };
        let mut first = alone.clone();
        read_result(&mut Ledger::default(), n, members.clone(), &mut first);
        let id = first.external_ids.tmdb_id.as_deref();
        let key = (
            first.kind.map_or("unknown", MediaKind::as_str),
            id.and_then(|id| id.parse().ok()).unwrap_or(u64::MAX),
            id.map_or(self.results.len(), |_| 0),
        );
        let row = self.rows.entry(key).or_insert_with(|| ParsedRow {
            entry: alone,
            original: String::new(),
        });
        read_result(&mut self.ledger, n, members, &mut row.entry);
        if !row.original.is_empty() {
            row.original.push('\n');
        }
        row.original.push_str(&element.value.raw());
        let entry = &mut row.entry;
        match list {
            List::Rated => entry.status = Some(EntryStatus::Completed.as_str().to_owned()),
            List::Watchlist => {
                entry
                    .status
                    .get_or_insert_with(|| EntryStatus::Planning.as_str().to_owned());
            }
            List::Favourite => entry.favourite = Some(true),
        }
        self.results.push(key);
    }

    /// The rows, by kind and id, and every part under its row's number.
    fn finish(self) -> Result<Parsed, ImportExportError> {
        let numbers: BTreeMap<&TitleKey, usize> = self.rows.keys().zip(0..).collect();
        let rows: Vec<Option<usize>> = self
            .results
            .iter()
            .map(|key| numbers.get(key).copied())
            .collect();
        let mut parts = self.ledger.finish()?;
        for part in &mut parts {
            part.row = part.row.and_then(|n| rows.get(n).copied().flatten());
        }
        Ok(Parsed {
            rows: self.rows.into_values().collect(),
            parts,
        })
    }
}

fn read_result(
    ledger: &mut Ledger,
    row: Option<usize>,
    members: Vec<Field<Json<'_>>>,
    entry: &mut ImportEntry,
) {
    let (v4, plain): (Vec<_>, Vec<_>) = fields::once_each(ledger, row, members)
        .into_iter()
        .partition(|m| m.name == "account_rating");
    fields::read(ledger, row, plain, RESULT, entry);
    for rating in v4 {
        let members = json::nested(ledger, row, &rating);
        fields::read(ledger, row, members, ACCOUNT_RATING, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_list_is_named_in_the_refusal() {
        let err = parse_tmdb_json(br#"{"seen/movies": {"page": 1, "results": []}}"#).unwrap_err();
        assert!(err.to_string().contains("seen/movies"));
    }

    #[test]
    fn json_that_is_no_tmdb_shape_is_refused() {
        for json in [
            "<myanimelist/>",
            r#"[{"mal_id": 1}]"#,
            "{}",
            "[1]",
            "null",
            r#"{"results": 3}"#,
        ] {
            assert!(parse_tmdb_json(json.as_bytes()).is_err(), "{json}");
        }
        assert!(parse_tmdb_json(b"[]").unwrap().rows.is_empty());
    }
}
