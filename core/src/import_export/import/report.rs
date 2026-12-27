//! What became of every part of an imported file.
//!
//! A parser reads a file through a [`Ledger`], which records each part it
//! meets with exactly one [`Fate`]: mapped to something in Stacks, read but
//! with no place in Stacks, or unexpected. The last two are the
//! [`Finding`]s kept on the import and shown to its owner, so nothing a file
//! says is lost without them being told.
//!
//! A part is a field with one value, or a whole nested value Stacks does not
//! look inside. The containers a parser does look inside (a row, a page) are
//! not parts themselves; their contents are.

use serde::{Deserialize, Serialize};

use crate::import_export::error::ImportExportError;
use crate::import_export::models::ImportEntry;

/// The most parts one file may have. A long list has some twenty a title, so
/// this is a list of over twenty thousand; a file past it is refused rather
/// than reported in part.
pub const MAX_PARTS: usize = 500_000;

/// What a reader made of a value: `None` when the value says nothing (blank,
/// `null`, or the source's own way of writing "none"), and why it cannot be
/// read otherwise.
pub type Read<T> = Result<Option<T>, String>;

/// What became of one part of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// Stacks used it: to fill a row in, or to check that the file is whole.
    /// A known field that says nothing is here too: there is nothing in it
    /// to lose.
    Mapped,
    /// A field the source is known to write, for which Stacks has no place.
    NoPlace,
    /// A field Stacks does not know, or a value it cannot read, and why.
    Unexpected(String),
}

/// One part of a file, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// The row it belongs to (from 0), or `None` for the file itself.
    pub row: Option<usize>,
    /// Where it is: a JSONPath (`$.data[0].list_status.score`) or an XPath
    /// (`/myanimelist/anime[1]/my_score`).
    pub path: String,
    /// The value as the file writes it: JSON text, or an XML element's text
    /// (its markup, when it holds elements).
    pub value: String,
    pub fate: Fate,
}

/// Which group a [`Finding`] is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingGroup {
    NoPlace,
    Unexpected,
}

/// A part of a file Stacks did not keep, as `imports.findings` stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub group: FindingGroup,
    /// The row's number, from 1; `None` for a part of the file itself.
    pub row: Option<i32>,
    /// See [`Part::path`].
    pub path: String,
    /// See [`Part::value`].
    pub value: String,
    /// Why it is unexpected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One row of a file: what it says in Stacks' terms, and its own words.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedRow {
    pub entry: ImportEntry,
    /// The row as the file writes it, byte for byte. A title on several TMDB
    /// lists has each of its occurrences, one after another on new lines.
    pub original: String,
}

/// A file, read whole: its rows, and the fate of every part of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Parsed {
    pub rows: Vec<ParsedRow>,
    pub parts: Vec<Part>,
}

impl Parsed {
    /// The rows in Stacks' terms alone.
    pub fn entries(&self) -> Vec<ImportEntry> {
        self.rows.iter().map(|r| r.entry.clone()).collect()
    }

    /// The parts Stacks did not keep, in the order they were read.
    pub fn findings(&self) -> Vec<Finding> {
        self.parts
            .iter()
            .filter_map(|p| {
                let (group, reason) = match &p.fate {
                    Fate::Mapped => return None,
                    Fate::NoPlace => (FindingGroup::NoPlace, None),
                    Fate::Unexpected(why) => (FindingGroup::Unexpected, Some(why.clone())),
                };
                Some(Finding {
                    group,
                    row: p.row.and_then(|r| i32::try_from(r + 1).ok()),
                    path: p.path.clone(),
                    value: p.value.clone(),
                    reason,
                })
            })
            .collect()
    }
}

/// Records the fate of each part as a parser meets it.
#[derive(Debug, Default)]
pub struct Ledger {
    parts: Vec<Part>,
    overflowed: bool,
}

impl Ledger {
    pub fn record(&mut self, row: Option<usize>, path: &str, value: String, fate: Fate) {
        if self.parts.len() >= MAX_PARTS {
            self.overflowed = true;
            return;
        }
        self.parts.push(Part {
            row,
            path: path.to_owned(),
            value,
            fate,
        });
    }

    pub fn unexpected(
        &mut self,
        row: Option<usize>,
        path: &str,
        value: String,
        why: impl Into<String>,
    ) {
        self.record(row, path, value, Fate::Unexpected(why.into()));
    }

    /// Every part recorded, or a refusal when there were too many to keep.
    pub fn finish(self) -> Result<Vec<Part>, ImportExportError> {
        if self.overflowed {
            return Err(ImportExportError::ParseError(format!(
                "the file has more than {MAX_PARTS} values, more than an import can account for; \
                 split it"
            )));
        }
        Ok(self.parts)
    }
}
