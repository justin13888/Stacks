//! A MyDramaList list, copied off its page and pasted.
//!
//! MyDramaList has no export, so this reads what copying the whole of
//! `https://mydramalist.com/dramalist/<username>` gives, pasted or saved as a
//! text file. The table in it starts at the line naming its columns and ends
//! at the page's footer; the page around it is not the list and is left
//! alone. In between, each title is
//!
//! ```text
//! 12
//! A Title
//!     Completed   South Korea     2021    Drama
//! 8.5
//!
//! 16/16
//!
//! notes, when there are any
//! ```
//!
//! read as cells ([`cells`]), so the blank lines, the spacing and which cells
//! share a line make no difference. Every cell of the table is accounted for
//! ([`super::report`]): what does not fit where it stands is unexpected. A
//! table that is not whole (no header, no footer, a row number missing) is
//! refused.
//!
//! A row listed twice under different numbers is one row with both numbers.
//!
//! The file is the text, or a JSON object of what the clipboard held:
//! `{"text": "…", "html": "…"}`. The text is what is read. The HTML only
//! gives the titles their MyDramaList ids, which its links have ([`links`]).

use std::collections::HashMap;
use std::ops::Range;

use serde::Deserialize;

use crate::import_export::error::ImportExportError;
use crate::import_export::import::report::{Fate, Ledger, Parsed, ParsedRow, Read};
use crate::import_export::models::ImportEntry;

mod cells;
mod links;
mod words;

use cells::{Cell, Page};
use words::{country, kind, progress, score, status, year};

/// The table's columns, in order.
const COLUMNS: [&str; 9] = [
    "#", "Title", "Status", "Country", "Year", "Type", "Score", "Progress", "Notes",
];

/// How to get a copy that reads.
const COPY_AGAIN: &str = "open https://mydramalist.com/dramalist/<username>, let the whole list \
                          load, select everything on the page and copy it";

/// What a browser's clipboard held.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clipboard {
    text: String,
    #[serde(default)]
    html: Option<String>,
}

fn refuse(why: impl std::fmt::Display) -> ImportExportError {
    ImportExportError::ParseError(format!("MyDramaList: {why}"))
}

/// Read a pasted list.
pub fn parse_mdl_paste(data: &[u8]) -> Result<Parsed, ImportExportError> {
    let text = std::str::from_utf8(data)
        .map_err(|_| refuse("the file is not UTF-8 text; save it as UTF-8"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('{') {
        let held: Clipboard = serde_json::from_str(text)
            .map_err(|e| refuse(format_args!("not a copied page ({e})")))?;
        return read(&held.text, held.html.as_deref());
    }
    read(text, None)
}

fn read(text: &str, html: Option<&str>) -> Result<Parsed, ImportExportError> {
    let page = Page::new(text);
    let (header, table) = table(&page.cells)?;
    let mut ledger = Ledger::default();
    for cell in &page.cells[header] {
        ledger.record(None, &cell.path(), cell.text.clone(), Fate::Mapped);
    }
    let cells = &page.cells[table];
    let listed = rows(cells)?;
    for cell in &cells[..listed.first().map_or(0, |r| r.cells.start)] {
        unexpected(&mut ledger, None, cell, "it is before the list's first row");
    }
    let titles: Vec<&str> = listed.iter().map(|r| r.title(cells)).collect();
    let ids = links::ids(html.unwrap_or_default(), &titles);

    // By what a row says, its number aside: one that says the same as an
    // earlier row is that row again.
    let mut said: HashMap<(Option<&str>, Vec<&str>), usize> = HashMap::new();
    let mut rows: Vec<ParsedRow> = Vec::new();
    for (row, id) in listed.iter().zip(&ids) {
        let own = &cells[row.cells.clone()];
        let words = own[1..].iter().map(|c| c.text.as_str()).collect();
        let at = *said.entry((id.as_deref(), words)).or_insert(rows.len());
        let mut entry = read_row(&mut ledger, at, own);
        let original = page.lines(own);
        if let Some(first) = rows.get_mut(at) {
            first.entry.numbers.push(row.number);
            first.original.push('\n');
            first.original.push_str(&original);
        } else {
            entry.external_ids.mdl_id = id.clone();
            entry.numbers.push(row.number);
            rows.push(ParsedRow { entry, original });
        }
    }
    Ok(Parsed {
        rows,
        parts: ledger.finish()?,
    })
}

/// Where the table's header is among the cells, and its rows after it.
fn table(cells: &[Cell]) -> Result<(Range<usize>, Range<usize>), ImportExportError> {
    let header = cells
        .windows(COLUMNS.len())
        .position(|w| {
            w.iter()
                .zip(COLUMNS)
                .all(|(cell, column)| cell.text.eq_ignore_ascii_case(column))
        })
        .ok_or_else(|| {
            refuse(format_args!(
                "the list's header (the line {}) is not in the copy; {COPY_AGAIN}",
                COLUMNS.join(" ")
            ))
        })?;
    let start = header + COLUMNS.len();
    // The last one: what a note says cannot end the list early.
    let mut end = cells[start..]
        .iter()
        .rposition(|c| {
            c.text.contains('©') && c.text.to_lowercase().contains("all rights reserved")
        })
        .map(|at| start + at)
        .ok_or_else(|| {
            refuse(format_args!(
                "the copy ends before the page's footer (“© Copyright … All rights reserved.”), \
                 so rows may be missing; {COPY_AGAIN}"
            ))
        })?;
    if end > start && cells[end - 1].text == "MyDramaList" {
        end -= 1;
    }
    Ok((header..start, start..end))
}

/// One row of the table.
struct Listed {
    /// The number the list gives it.
    number: i32,
    /// Its cells, up to the next row's.
    cells: Range<usize>,
}

impl Listed {
    fn title<'a>(&self, cells: &'a [Cell]) -> &'a str {
        &cells[self.cells.start + 1].text
    }
}

/// The table's rows, numbered from 1 with none missing.
fn rows(cells: &[Cell]) -> Result<Vec<Listed>, ImportExportError> {
    let mut rows: Vec<Listed> = Vec::new();
    let mut at = 0;
    while at < cells.len() {
        let Some(number) = row_number(&cells[at..]) else {
            at += 1;
            continue;
        };
        let expected = rows.last().map_or(1, |r| r.number.saturating_add(1));
        if number != expected {
            return Err(refuse(format_args!(
                "row {number} (line {}) comes where row {expected} should, so rows are missing or \
                 cannot be read; {COPY_AGAIN}",
                cells[at].line
            )));
        }
        if let Some(before) = rows.last_mut() {
            before.cells.end = at;
        }
        rows.push(Listed {
            number,
            cells: at..cells.len(),
        });
        // Past the title, which may be a number itself.
        at += 2;
    }
    if rows.is_empty() {
        return Err(refuse(format_args!(
            "no titles can be read under the list's header; {COPY_AGAIN}"
        )));
    }
    Ok(rows)
}

/// The number of the row `cells` begin with, if they begin with one: a number
/// and a title, then cells most of which read as a row's do. Not all of them
/// have to, so a value Stacks does not know is reported and its row is not
/// taken for something else.
fn row_number(cells: &[Cell]) -> Option<i32> {
    let number = cells.first()?.text.parse().ok()?;
    let facts = cells.get(2..)?;
    let text = |at: usize| facts.get(at).map(|c| c.text.as_str()).unwrap_or_default();
    let fits = [
        status(text(0)).is_some(),
        country(text(1)).is_some(),
        matches!(year(text(2)), Ok(Some(_))),
        kind(text(3)).is_some(),
        matches!(score(text(4)), Ok(Some(_))),
    ];
    (fits.iter().filter(|f| **f).count() >= 3).then_some(number)
}

/// Record a cell that does not fit where it is. A blank one says nothing.
fn unexpected(ledger: &mut Ledger, row: Option<usize>, cell: &Cell, why: impl Into<String>) {
    if !cell.text.is_empty() {
        ledger.unexpected(row, &cell.path(), cell.text.clone(), why);
    }
}

/// Record a cell and keep what it reads as.
fn take<T>(ledger: &mut Ledger, row: usize, cell: &Cell, read: Read<T>) -> Option<T> {
    match read {
        Ok(value) => {
            if !cell.text.is_empty() {
                ledger.record(Some(row), &cell.path(), cell.text.clone(), Fate::Mapped);
            }
            value
        }
        Err(why) => {
            unexpected(ledger, Some(row), cell, why);
            None
        }
    }
}

/// Read one row's cells: a number, a title, the four facts, and what follows.
fn read_row(ledger: &mut Ledger, row: usize, cells: &[Cell]) -> ImportEntry {
    let mut entry = ImportEntry {
        source: "mdl".into(),
        ..Default::default()
    };
    // `row_number` found at least three facts, but the table may end in them.
    let (head, rest) = cells.split_at(cells.len().min(6));
    for (at, cell) in head.iter().enumerate() {
        let known = |found: bool, what: &str| match cell.text.as_str() {
            "" => Ok(()),
            _ if found => Ok(()),
            _ => Err(format!("not {what} Stacks knows")),
        };
        let read = match at {
            0 => Ok(()),
            1 => {
                entry.title = Some(cell.text.clone()).filter(|t| !t.is_empty());
                Ok(())
            }
            2 => {
                let read = status(&cell.text);
                match read {
                    Some(words::Status::Entry(status)) => {
                        entry.status = Some(status.as_str().to_owned());
                    }
                    Some(words::Status::Unmapped(list)) => entry.list = Some(list),
                    None => {
                        entry.blocked = Some(format!(
                            "the list gives its status as “{}”, not one Stacks knows; add the \
                             title to your library yourself",
                            cell.text
                        ));
                    }
                }
                known(read.is_some(), "a status")
            }
            3 => {
                entry.country = country(&cell.text).map(str::to_owned);
                known(entry.country.is_some(), "a country")
            }
            4 => year(&cell.text).map(|y| entry.year = y),
            _ => {
                let read = kind(&cell.text);
                entry.kind = read.flatten();
                known(read.is_some(), "a type")
            }
        };
        take(ledger, row, cell, read.map(Some));
    }
    read_rest(ledger, row, rest, &mut entry);
    entry
}

/// What follows a row's facts: its score, its progress (with the buttons that
/// edit it around it, in some copies) and its notes.
fn read_rest(ledger: &mut Ledger, row: usize, cells: &[Cell], entry: &mut ImportEntry) {
    let mut scored = false;
    let mut told = None;
    let mut edited = false;
    for (at, cell) in cells.iter().enumerate() {
        let text = cell.text.as_str();
        if told.is_none() {
            if let Some(read) = progress(text) {
                told = Some(at);
                if let Some((watched, total)) = take(ledger, row, cell, read.map(Some)) {
                    entry.progress = Some(watched);
                    entry.total_episodes = total;
                }
            } else if !scored && score(text).is_ok() && !text.is_empty() {
                scored = true;
                entry.score = take(ledger, row, cell, score(text)).filter(|n| *n > 0);
            } else if !edited && matches!(text, "−" | "-") {
                edited = true;
                take(ledger, row, cell, Ok(Some(())));
            } else if scored {
                unexpected(ledger, Some(row), cell, "not a progress like 3/16");
            } else {
                unexpected(ledger, Some(row), cell, "not a score from 0 to 10");
            }
        } else if edited && text == "+" && told == Some(at - 1) {
            take(ledger, row, cell, Ok(Some(())));
        } else if entry.notes.is_none() && !text.is_empty() {
            entry.notes = take(ledger, row, cell, Ok(Some(text.to_owned())));
        } else {
            unexpected(ledger, Some(row), cell, "the row was already complete");
        }
    }
    // A value that is not there has nowhere of its own.
    for (given, what) in [(scored, "score"), (told.is_some(), "progress")] {
        if !given {
            let at = entry.title.clone().unwrap_or_default();
            ledger.unexpected(
                Some(row),
                &format!("the {what} of “{at}”"),
                String::new(),
                format!("the row has no {what} that can be read"),
            );
        }
    }
}
