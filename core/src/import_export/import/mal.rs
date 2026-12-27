//! MyAnimeList exports.
//!
//! - **MAL XML** is the file MAL's own "Export" page produces
//!   (`animelist_*.xml`, after `gunzip`).
//! - **MAL JSON** is either MAL API v2's anime list
//!   (`GET /v2/users/{user}/animelist?fields=list_status,num_episodes,media_type,start_date`,
//!   one page `{"data": [...]}`, several pages as an array, or the bare
//!   `data` array), or the loose array
//!   `[{"mal_id", "title", "status", "score", "episodes_watched",
//!   "started_at", "completed_at"}]` earlier Stacks releases read.
//!
//! [`tables`] says what each field MAL writes is to Stacks: the
//! status, the score (MAL's 0 is "no score"), the episodes watched, the
//! start and finish dates with their precision (MAL writes `0000-00-00` for
//! none and zeroes for an unknown month or day), the rewatch count, whether
//! a rewatch is under way, the comments and the tags are kept; the rest has
//! no place. A field in no table, or a value its field cannot hold, is
//! unexpected ([`super::report`]).
//!
//! A manga list is refused, whether its fields or a title's media type say
//! so, and so is an API page that names a page before or after it which the
//! file does not have.

use std::collections::HashSet;

use crate::import_export::error::ImportExportError;
use crate::import_export::import::fields::{self, Field, Value};
use crate::import_export::import::json::{self, Json};
use crate::import_export::import::report::{Fate, Ledger, Parsed, ParsedRow};
use crate::import_export::import::xml::{self, Element};
use crate::import_export::models::ImportEntry;

mod tables;

use tables::{API_LIST_STATUS, API_NODE, LOOSE, MANGA_ONLY, MANGA_TYPES, XML_ANIME, XML_INFO};

fn refuse(format: &str, why: impl std::fmt::Display) -> ImportExportError {
    ImportExportError::ParseError(format!("{format}: {why}"))
}

fn manga(format: &str) -> ImportExportError {
    refuse(
        format,
        "this is a manga list, and Stacks tracks only movies and shows; export your anime list",
    )
}

/// Whether a field of a title says it is a manga: only a manga has it, or it
/// gives a manga's media type.
fn is_manga<V: Value>(field: &Field<V>) -> bool {
    match field.name.as_str() {
        "media_type" | "series_type" => matches!(
            field.value.text(),
            Ok(Some(raw)) if MANGA_TYPES.contains(&fields::media_type(&raw).as_str())
        ),
        name => MANGA_ONLY.contains(&name),
    }
}

fn new_entry() -> ImportEntry {
    ImportEntry {
        source: "mal".into(),
        ..Default::default()
    }
}

/// Parse a MAL XML export. Gzipped uploads are rejected with a clear message —
/// decompress with `gunzip` first.
pub fn parse_mal_xml(data: &[u8]) -> Result<Parsed, ImportExportError> {
    const FORMAT: &str = "MAL XML";
    if data.starts_with(b"\x1f\x8b") {
        return Err(ImportExportError::ParseError(
            "MAL export appears to be gzipped — decompress it before uploading".to_string(),
        ));
    }
    let root = xml::document(data)?;
    if root.name != "myanimelist" {
        return Err(refuse(
            FORMAT,
            format!(
                "a MyAnimeList export holds <myanimelist>, not <{}>",
                root.name
            ),
        ));
    }
    let mut ledger = Ledger::default();
    let mut rows = Vec::new();
    let mut info = None;
    for field in root.fields(&mut ledger, None, "/myanimelist", &["anime", "myinfo"]) {
        match field.name.as_str() {
            "manga" => return Err(manga(FORMAT)),
            "anime" => {
                let row = Some(rows.len());
                let original = field.value.source.to_owned();
                let mut entry = new_entry();
                let fields = inside(&mut ledger, row, field);
                if fields.iter().any(is_manga) {
                    return Err(manga(FORMAT));
                }
                fields::read(&mut ledger, row, fields, XML_ANIME, &mut entry);
                rows.push(ParsedRow { entry, original });
            }
            "myinfo" if info.is_none() => info = Some(field),
            name => {
                // A second one is not looked inside, so it says its own.
                if name == "myinfo" && field.value.children.is_empty() {
                    field
                        .value
                        .record_attributes(&mut ledger, None, &field.path);
                }
                fields::set_aside(&mut ledger, None, &field, false);
            }
        }
    }
    if let Some(info) = info {
        let info = inside(&mut ledger, None, info);
        for field in fields::once_each(&mut ledger, None, info) {
            match field.name.as_str() {
                // 1 is an anime list, 2 a manga list.
                "user_export_type" => match fields::whole(&field.value, 1..=2) {
                    Ok(Some(2)) => return Err(manga(FORMAT)),
                    read => {
                        fields::take(&mut ledger, None, &field, read);
                    }
                },
                "user_total_anime" => {
                    let total = fields::whole(&field.value, 0..=i64::from(i32::MAX));
                    let total = total.and_then(|n| agrees(n, rows.len(), "anime"));
                    fields::take(&mut ledger, None, &field, total);
                }
                name => {
                    let known = XML_INFO.contains(&name);
                    fields::set_aside(&mut ledger, None, &field, known);
                }
            }
        }
    }
    Ok(Parsed {
        rows,
        parts: ledger.finish()?,
    })
}

/// The fields of an element Stacks looks inside. One that is empty is
/// recorded as saying nothing.
fn inside<'a>(
    ledger: &mut Ledger,
    row: Option<usize>,
    field: Field<Element<'a>>,
) -> Vec<Field<Element<'a>>> {
    if field.value.is_blank() {
        ledger.record(row, &field.path, String::new(), Fate::Mapped);
    }
    field.value.fields(ledger, row, &field.path, &[])
}

/// Whether a count the file gives of itself is what the file holds.
pub(super) fn agrees(says: Option<i64>, holds: usize, what: &str) -> Result<Option<i64>, String> {
    match says {
        Some(n) if usize::try_from(n) != Ok(holds) => Err(format!("the file holds {holds} {what}")),
        says => Ok(says),
    }
}

/// The shapes of an array in a MAL JSON file, told by a member each one's
/// elements have.
const SHAPES: &[(&str, Shape)] = &[
    ("data", Shape::Pages),
    ("node", Shape::Items),
    ("mal_id", Shape::Loose),
];

#[derive(Debug, Clone, Copy)]
enum Shape {
    Pages,
    Items,
    Loose,
}

/// Parse a MAL JSON export, in any shape [the module](self) lists.
pub fn parse_mal_json(data: &[u8]) -> Result<Parsed, ImportExportError> {
    let doc = json::document(data, FORMAT)?;
    let mut list = List::default();
    if doc.has("data") {
        let page = Field {
            name: String::new(),
            path: "$".into(),
            value: doc,
        };
        list.page(page)?;
    } else {
        let elements = doc
            .elements("$")
            .ok_or_else(|| refuse(FORMAT, UNKNOWN_SHAPE))?;
        let shape = elements.iter().find_map(|e| {
            let (_, shape) = SHAPES.iter().find(|(name, _)| e.value.has(name))?;
            Some(*shape)
        });
        match shape {
            None if elements.is_empty() => {
                list.ledger.record(None, "$", doc.raw(), Fate::Mapped);
            }
            None => return Err(refuse(FORMAT, UNKNOWN_SHAPE)),
            Some(Shape::Pages) => {
                for page in elements {
                    list.page(page)?;
                }
            }
            Some(Shape::Items) => list.items(elements)?,
            Some(Shape::Loose) => list.loose(elements)?,
        }
    }
    list.check_pages()?;
    Ok(Parsed {
        rows: list.rows,
        parts: list.ledger.finish()?,
    })
}

const FORMAT: &str = "MAL JSON";
const UNKNOWN_SHAPE: &str = "not a MAL API anime list or a Stacks MAL array";

/// A MAL JSON file being read.
#[derive(Default)]
struct List {
    ledger: Ledger,
    rows: Vec<ParsedRow>,
    pages: Vec<Page>,
}

/// What one API page says of the pages around it.
#[derive(Debug, Clone, Copy)]
struct Page {
    next: Option<Link>,
    previous: Option<Link>,
}

/// The place in the list a page's link names, as far as it can be read.
#[derive(Debug, Clone, Copy)]
struct Link {
    offset: Option<u64>,
    limit: Option<u64>,
}

impl Link {
    fn read(url: &str) -> Self {
        let query = url.split_once('?').map_or("", |(_, query)| query);
        let number = |name: &str| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(n, _)| *n == name)
                .and_then(|(_, value)| value.parse().ok())
        };
        Self {
            offset: number("offset"),
            limit: number("limit"),
        }
    }
}

impl Page {
    /// Where in the list the page starts, when it says.
    fn start(self) -> Option<u64> {
        match self.previous {
            None => Some(0),
            Some(previous) => previous.offset?.checked_add(previous.limit?),
        }
    }
}

impl List {
    /// One response page: its `data`, and what its `paging` says.
    fn page(&mut self, page: Field<Json<'_>>) -> Result<(), ImportExportError> {
        let Some(members) = page
            .value
            .members(&page.path)
            .filter(|_| page.value.has("data"))
        else {
            self.ledger
                .unexpected(None, &page.path, page.value.raw(), "not a page of a list");
            return Ok(());
        };
        let mut around = Page {
            next: None,
            previous: None,
        };
        for field in fields::once_each(&mut self.ledger, None, members) {
            match field.name.as_str() {
                "data" => {
                    if field.value.elements("").is_none() {
                        return Err(refuse(FORMAT, format!("{} is not a list", field.path)));
                    }
                    let items = json::listed(&mut self.ledger, None, &field);
                    self.items(items)?;
                }
                "paging" => {
                    let links = json::nested(&mut self.ledger, None, &field);
                    for link in fields::once_each(&mut self.ledger, None, links) {
                        let slot = match link.name.as_str() {
                            "next" => &mut around.next,
                            "previous" => &mut around.previous,
                            _ => {
                                fields::set_aside(&mut self.ledger, None, &link, false);
                                continue;
                            }
                        };
                        let url = link.value.text();
                        *slot = fields::take(&mut self.ledger, None, &link, url)
                            .map(|url| Link::read(&url));
                    }
                }
                _ => fields::set_aside(&mut self.ledger, None, &field, false),
            }
        }
        self.pages.push(around);
        Ok(())
    }

    /// Refuse a file that lacks a page one of its pages links to. A page is
    /// found by where it starts; where a link does not say, the page has to
    /// be the one beside it in the file.
    fn check_pages(&self) -> Result<(), ImportExportError> {
        let starts: Option<HashSet<u64>> = self.pages.iter().map(|p| p.start()).collect();
        let holds = |link: Link, beside: bool| match (link.offset, &starts) {
            (Some(offset), Some(starts)) => starts.contains(&offset),
            _ => beside,
        };
        for (i, page) in self.pages.iter().enumerate() {
            let missing = if page
                .next
                .is_some_and(|l| !holds(l, i + 1 < self.pages.len()))
            {
                "after"
            } else if page.previous.is_some_and(|l| !holds(l, i > 0)) {
                "before"
            } else {
                continue;
            };
            return Err(refuse(
                FORMAT,
                format!(
                    "the list has another page {missing} page {} of the file, which the file \
                     does not hold; save every page and upload them together, as one array",
                    i + 1
                ),
            ));
        }
        Ok(())
    }

    /// Begin the next row with the members of an element, or record it as
    /// unexpected when it is no object.
    fn row<'a>(&mut self, element: &Field<Json<'a>>) -> Option<(usize, Vec<Field<Json<'a>>>)> {
        let Some(members) = element.value.members(&element.path) else {
            self.ledger.unexpected(
                None,
                &element.path,
                element.value.raw(),
                "not an entry of a list",
            );
            return None;
        };
        let row = self.rows.len();
        if members.is_empty() {
            self.ledger
                .record(Some(row), &element.path, element.value.raw(), Fate::Mapped);
        }
        Some((row, members))
    }

    fn items(&mut self, items: Vec<Field<Json<'_>>>) -> Result<(), ImportExportError> {
        for item in items {
            let Some((row, members)) = self.row(&item) else {
                continue;
            };
            let mut entry = new_entry();
            for field in fields::once_each(&mut self.ledger, Some(row), members) {
                let table = match field.name.as_str() {
                    "node" => API_NODE,
                    "list_status" => API_LIST_STATUS,
                    _ => {
                        fields::set_aside(&mut self.ledger, Some(row), &field, false);
                        continue;
                    }
                };
                let members = json::nested(&mut self.ledger, Some(row), &field);
                if members.iter().any(is_manga) {
                    return Err(manga(FORMAT));
                }
                fields::read(&mut self.ledger, Some(row), members, table, &mut entry);
            }
            self.rows.push(ParsedRow {
                entry,
                original: item.value.raw(),
            });
        }
        Ok(())
    }

    fn loose(&mut self, elements: Vec<Field<Json<'_>>>) -> Result<(), ImportExportError> {
        for element in elements {
            let Some((row, members)) = self.row(&element) else {
                continue;
            };
            if members.iter().any(is_manga) {
                return Err(manga(FORMAT));
            }
            let mut entry = new_entry();
            fields::read(&mut self.ledger, Some(row), members, LOOSE, &mut entry);
            self.rows.push(ParsedRow {
                entry,
                original: element.value.raw(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::enums::DatePrecision;

    #[test]
    fn an_empty_export_is_not_an_error() {
        let parsed =
            parse_mal_xml(br#"<?xml version="1.0"?><myanimelist></myanimelist>"#).expect("parses");
        assert!(parsed.rows.is_empty());
    }

    #[test]
    fn gzipped_uploads_are_rejected_with_guidance() {
        let err = parse_mal_xml(&[0x1f, 0x8b, 0x08, 0x00]).unwrap_err();
        assert!(err.to_string().contains("gzipped"));
    }

    #[test]
    fn malformed_xml_is_an_error_not_a_panic() {
        for xml in [
            "<myanimelist><anime>",
            "not xml at all",
            "",
            "<myanimelist/>trailing",
            "<myanimelist/><myanimelist/>",
            "<myanimelist></anime>",
            "<myanimelist>&nosuch;</myanimelist>",
            "<!DOCTYPE x [<!ENTITY a 'b'>]><myanimelist/>",
            "<myanimelist>\0</myanimelist>",
        ] {
            assert!(parse_mal_xml(xml.as_bytes()).is_err(), "{xml}");
        }
        let deep = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
        assert!(parse_mal_xml(deep.as_bytes()).is_err());
    }

    #[test]
    fn a_zero_score_is_no_score_and_a_partial_date_keeps_its_precision() {
        let xml = br#"<myanimelist><anime>
            <series_animedb_id>1</series_animedb_id>
            <my_score>0</my_score>
            <my_start_date>2019-04-00</my_start_date>
            <my_finish_date>0000-00-00</my_finish_date>
            <my_status>On-Hold</my_status>
        </anime></myanimelist>"#;
        let [e] = parse_mal_xml(xml).unwrap().entries().try_into().unwrap();
        assert_eq!(e.score, None);
        assert_eq!(e.status.as_deref(), Some("paused"));
        assert_eq!(e.started.map(|d| d.precision), Some(DatePrecision::Month));
        assert_eq!(e.completed, None);
    }

    #[test]
    fn the_loose_array_still_reads() {
        let json = br#"[{"mal_id":30,"title":"Evangelion","status":"completed","score":9,
                         "episodes_watched":26}]"#;
        let entries = parse_mal_json(json).expect("parses").entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].external_ids.mal_id.as_deref(), Some("30"));
        assert_eq!(entries[0].score, Some(90));
        assert_eq!(entries[0].title.as_deref(), Some("Evangelion"));
    }

    #[test]
    fn json_that_is_no_mal_shape_is_refused() {
        for json in [
            r#"{"hello": "world"}"#,
            "<xml/>",
            "{}",
            "3",
            "[1, 2]",
            r#"[{"anime_id": 1, "anime_title": "x"}]"#,
            r#"{"data": {"node": {}}}"#,
        ] {
            assert!(parse_mal_json(json.as_bytes()).is_err(), "{json}");
        }
        assert!(parse_mal_json(b"[]").unwrap().rows.is_empty());
    }
}
