//! Reading a row's fields, whichever format they are written in.
//!
//! Each file shape is a [`Table`] of the fields its source writes, saying
//! what each one is. [`read`] takes every field of a row through its table
//! and records what became of it: one not in the table is unexpected, and so
//! is a value outside what its field can hold. Nothing is defaulted, clamped
//! or passed over.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use crate::entity::enums::MediaKind;
use crate::import_export::import::report::{Fate, Ledger, Read};
use crate::import_export::models::{
    ImportEntry, MAX_EPISODES, MAX_REWATCHES, read_date, read_status,
};

/// The most tags one title may be given, repeats included: each one is
/// looked up and assigned on its own when the row is applied. A longer list
/// is unexpected as a whole, so no part of it is dropped unseen.
pub const MAX_TAGS: usize = 200;

/// Why a list of tags past [`MAX_TAGS`] is not read.
pub fn too_many_tags() -> String {
    format!("more than {MAX_TAGS} tags on one title")
}

/// The most characters a tag's name may have, as when one is made by hand.
pub const MAX_TAG_CHARS: usize = 100;

/// A tag's name, unless it is past [`MAX_TAG_CHARS`]: cut short, it would be
/// another tag.
pub fn tag_name(name: Read<String>) -> Read<String> {
    match name? {
        Some(name) if name.chars().count() > MAX_TAG_CHARS => Err(format!(
            "a tag name of more than {MAX_TAG_CHARS} characters"
        )),
        name => Ok(name),
    }
}

/// A value of a file, in the terms every format shares.
pub trait Value {
    /// The value as the file writes it.
    fn raw(&self) -> String;
    /// Whether the value says nothing.
    fn is_blank(&self) -> bool;
    /// A trimmed string; blank is `None`.
    fn text(&self) -> Read<String>;
    fn number(&self) -> Read<f64>;
    fn flag(&self) -> Read<bool>;
    /// The names in a list of tags, at most [`MAX_TAGS`], recording each part
    /// of the list.
    fn tags(&self, ledger: &mut Ledger, row: Option<usize>, path: &str) -> Vec<String>;
}

/// A named value, and where it is.
#[derive(Debug, Clone)]
pub struct Field<V> {
    pub name: String,
    pub path: String,
    pub value: V,
}

/// What a source's field is to Stacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// The source's own id for the title.
    Id,
    Title,
    Kind,
    /// A release date, of which Stacks keeps the year.
    Released,
    Episodes,
    Status,
    /// A MyAnimeList score: 1–10, and 0 for none.
    MalScore,
    /// A TMDB rating: 0–10, in halves.
    TmdbRating,
    Watched,
    Rewatches,
    Rewatching,
    Started,
    Finished,
    Notes,
    Tags,
    /// A field the source is known to write and Stacks has no place for.
    NoPlace,
}

/// The fields one kind of object is known to have.
pub type Table = [(&'static str, Key)];

/// `fields` without the ones given again: the first of a name counts, and
/// each later one is unexpected.
pub fn once_each<V: Value>(
    ledger: &mut Ledger,
    row: Option<usize>,
    fields: Vec<Field<V>>,
) -> Vec<Field<V>> {
    let mut seen = HashSet::new();
    fields
        .into_iter()
        .filter(|f| {
            let first = seen.insert(f.name.clone());
            if !first {
                ledger.unexpected(row, &f.path, f.value.raw(), "the field is given twice");
            }
            first
        })
        .collect()
}

/// Record what reading `field` came to, and keep what it gave.
pub fn take<V: Value, T>(
    ledger: &mut Ledger,
    row: Option<usize>,
    field: &Field<V>,
    read: Read<T>,
) -> Option<T> {
    let (value, fate) = match read {
        Ok(value) => (value, Fate::Mapped),
        Err(why) => (None, Fate::Unexpected(why)),
    };
    ledger.record(row, &field.path, field.value.raw(), fate);
    value
}

/// Record a field of the file itself, or a row's, that Stacks fills nothing
/// in from: known ones have no place, unless they say nothing.
pub fn set_aside<V: Value>(ledger: &mut Ledger, row: Option<usize>, field: &Field<V>, known: bool) {
    let fate = match (known, field.value.is_blank()) {
        (true, true) => Fate::Mapped,
        (true, false) => Fate::NoPlace,
        (false, _) => Fate::Unexpected("Stacks does not know this field".into()),
    };
    ledger.record(row, &field.path, field.value.raw(), fate);
}

/// Read a row's `fields` into `entry`, as `table` says.
pub fn read<V: Value>(
    ledger: &mut Ledger,
    row: Option<usize>,
    fields: Vec<Field<V>>,
    table: &Table,
    entry: &mut ImportEntry,
) {
    for field in once_each(ledger, row, fields) {
        let key = table
            .iter()
            .find(|(n, _)| *n == field.name)
            .map(|(_, k)| *k);
        match key {
            None | Some(Key::NoPlace) => set_aside(ledger, row, &field, key.is_some()),
            Some(Key::Tags) => {
                let mut seen: HashSet<String> = entry.tags.iter().cloned().collect();
                let tags = field.value.tags(ledger, row, &field.path);
                entry
                    .tags
                    .extend(tags.into_iter().filter(|tag| seen.insert(tag.clone())));
            }
            Some(key) => {
                let read = fill(entry, key, &field.value);
                if let Err(why) = &read {
                    block(entry, key, &field.value, why);
                }
                take(ledger, row, &field, read.map(Some));
            }
        }
    }
}

/// Keep a row from being applied when what could not be read is something
/// Stacks would otherwise have to make up: which status the title has, or
/// which of TMDB's two titles with one id it is.
fn block<V: Value>(entry: &mut ImportEntry, key: Key, value: &V, why: &str) {
    let what = match key {
        Key::Status => "status",
        Key::Kind if entry.source == "tmdb" => "media type",
        _ => return,
    };
    entry.blocked.get_or_insert_with(|| {
        format!(
            "the file gives its {what} as {}: {why}; add the title to your library yourself",
            value.raw()
        )
    });
}

/// Put one value where it goes in `entry`.
fn fill<V: Value>(entry: &mut ImportEntry, key: Key, value: &V) -> Result<(), String> {
    match key {
        Key::Id => {
            let id = whole(value, 1..=i64::from(i32::MAX))?.map(|n| n.to_string());
            let ids = &mut entry.external_ids;
            let slot = if entry.source == "tmdb" {
                &mut ids.tmdb_id
            } else {
                &mut ids.mal_id
            };
            once(slot, id)
        }
        Key::Title => once(&mut entry.title, value.text()?),
        Key::Kind => once(&mut entry.kind, kind(value)?),
        Key::Released => once(&mut entry.year, date(value)?.map(|d| d.year())),
        Key::Episodes => {
            let n = count(value, MAX_EPISODES)?.filter(|n| *n > 0);
            once(&mut entry.total_episodes, n)
        }
        Key::Status => {
            let status = value
                .text()?
                .map(|s| read_status(&s).ok_or_else(|| "not a status Stacks knows".to_owned()));
            once(
                &mut entry.status,
                status.transpose()?.map(|s| s.as_str().to_owned()),
            )
        }
        Key::MalScore => {
            let n = count(value, 10)?.filter(|n| *n > 0);
            once(&mut entry.score, n.map(|n| n * 10))
        }
        Key::TmdbRating => once(&mut entry.score, rating(value)?),
        Key::Watched => once(&mut entry.progress, count(value, MAX_EPISODES)?),
        Key::Rewatches => {
            let n = count(value, MAX_REWATCHES)?.filter(|n| *n > 0);
            once(&mut entry.rewatch_count, n)
        }
        Key::Rewatching => {
            entry.rewatching = value.flag()?.unwrap_or(false);
            Ok(())
        }
        Key::Started => once(&mut entry.started, date(value)?),
        Key::Finished => once(&mut entry.completed, date(value)?),
        Key::Notes => once(&mut entry.notes, value.text()?),
        Key::Tags | Key::NoPlace => Ok(()),
    }
}

/// Fill `slot`, unless the file already gave it another value.
fn once<T: PartialEq + std::fmt::Display>(
    slot: &mut Option<T>,
    value: Option<T>,
) -> Result<(), String> {
    match (&slot, value) {
        (_, None) => Ok(()),
        (Some(held), Some(value)) if *held != value => {
            Err(format!("the file already gives this title {held}"))
        }
        (_, value) => {
            *slot = value;
            Ok(())
        }
    }
}

/// A whole number within `range`.
pub fn whole<V: Value>(value: &V, range: RangeInclusive<i64>) -> Read<i64> {
    let Some(n) = value.number()? else {
        return Ok(None);
    };
    // Every bound is far inside the whole numbers an f64 holds exactly.
    if n.fract() == 0.0 && n >= *range.start() as f64 && n <= *range.end() as f64 {
        Ok(Some(n as i64))
    } else {
        Err(format!(
            "not a whole number from {} to {}",
            range.start(),
            range.end()
        ))
    }
}

fn count<V: Value>(value: &V, max: i32) -> Read<i32> {
    Ok(whole(value, 0..=i64::from(max))?.and_then(|n| i32::try_from(n).ok()))
}

/// A rating out of 10 on Stacks' 0–100 scale, which holds tenths of a point.
fn rating<V: Value>(value: &V) -> Read<i32> {
    let Some(n) = value.number()? else {
        return Ok(None);
    };
    let scaled = (n * 10.0).round();
    if (0.0..=100.0).contains(&scaled) && (n * 10.0 - scaled).abs() < 1e-6 {
        Ok(Some(scaled as i32))
    } else {
        Err("not a rating from 0 to 10 in tenths".into())
    }
}

fn date<V: Value>(value: &V) -> Read<crate::import_export::models::ImportDate> {
    value.text()?.map_or(Ok(None), |s| read_date(&s))
}

/// A media type's name, in the one spelling Stacks compares.
pub fn media_type(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

/// A MyAnimeList or TMDB media type. Only a movie is a movie, and MAL's
/// `unknown` is none.
fn kind<V: Value>(value: &V) -> Read<MediaKind> {
    let Some(raw) = value.text()? else {
        return Ok(None);
    };
    match media_type(&raw).as_str() {
        "movie" => Ok(Some(MediaKind::Movie)),
        "tv" | "show" | "series" | "ova" | "ona" | "special" | "tv_special" | "music" | "cm"
        | "pv" => Ok(Some(MediaKind::Show)),
        "unknown" => Ok(None),
        _ => Err("not a media type Stacks knows".into()),
    }
}
