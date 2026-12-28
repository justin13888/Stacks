//! Which AniList entry a TMDB season's episodes belong to.
//!
//! TMDB lists an anime as one show with several seasons, and AniList has one
//! entry per season or part. Only live data links the two: [`entries`] lists
//! the show's AniList entries, from an exact id or a title search, and
//! [`place`] puts each episode of a season in the entry that was airing on
//! its date. An episode is placed only when exactly one entry fits and the
//! episode counts agree; the likeliest is never picked.
//!
//! [`store`] keeps the result per season.

pub mod store;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::anilist::{AnimeEntry, MAX_ENTRIES};
use super::models::EpisodeInfo;
use super::provider::MetadataProvider;
use super::{MediaId, MediaKind, MetadataError, Provider};
use crate::entity::enums::{Category, HeldReason, MediaFormat};

/// How far apart two providers may date the same episode, in days: they
/// count from different time zones.
pub const SAME_AIR_DATE: u64 = 1;

/// How many links from its first entry a show is followed. A longer chain is
/// not listed whole, so nothing is placed in it.
const MAX_ROUNDS: usize = 20;

/// The TMDB season that holds the specials.
const SPECIALS: i32 = 0;

/// The AniList entries of one show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entries {
    pub all: Vec<AnimeEntry>,
    /// Why they do not name one show, if they do not.
    pub unclear: Option<HeldReason>,
}

/// Consecutive episodes of a season with the same outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub first: i32,
    pub last: i32,
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// Where a [`Part`]'s episodes are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Outcome {
    /// In the AniList entry with this id, which numbers the part's first
    /// episode `number`.
    Entry { entry: i32, number: i32 },
    /// In none that can be told.
    Unplaced { reason: HeldReason },
}

impl Part {
    /// The AniList entry and number of the season's episode `number`.
    pub fn entry_of(&self, number: i32) -> Option<(i32, i32)> {
        match self.outcome {
            Outcome::Entry {
                entry,
                number: from,
            } if (self.first..=self.last).contains(&number) => {
                Some((entry, from + (number - self.first)))
            }
            _ => None,
        }
    }

    /// The season's number for episode `number` of the AniList entry `id`.
    pub fn number_of(&self, id: i32, number: i32) -> Option<i32> {
        match self.outcome {
            Outcome::Entry {
                entry,
                number: from,
            } if entry == id => {
                let at = self.first.checked_add(number.checked_sub(from)?)?;
                (self.first..=self.last).contains(&at).then_some(at)
            }
            _ => None,
        }
    }
}

/// List the AniList entries of the show with any of `titles`: those linked to
/// the entry `exact` when an id is known, and otherwise to the entries a
/// search finds under exactly one of the titles. A search that finds two
/// shows, such as a remake with the same title, does not settle on either.
pub async fn entries(
    provider: &dyn MetadataProvider,
    titles: &[String],
    exact: Option<i32>,
) -> Result<Entries, MetadataError> {
    let seeds = match exact {
        Some(id) => vec![id],
        None => titled(provider, Provider::AniList, titles).await?,
    };
    linked(provider, seeds).await
}

/// The shows `provider` finds under exactly one of `titles`.
pub async fn titled(
    provider: &dyn MetadataProvider,
    of: Provider,
    titles: &[String],
) -> Result<Vec<i32>, MetadataError> {
    let mut wanted: Vec<String> = Vec::new();
    for title in titles.iter().map(|t| plain(t)) {
        if !title.is_empty() && !wanted.contains(&title) {
            wanted.push(title);
        }
    }
    let mut found = Vec::new();
    for query in &wanted {
        for item in provider.search(of, query, 1).await?.items {
            let names = [
                Some(&item.title),
                item.original_title.as_ref(),
                item.romaji_title.as_ref(),
            ];
            let named = names
                .into_iter()
                .flatten()
                .any(|n| wanted.contains(&plain(n)));
            let id = MediaId::parse(&item.cameo_media_id).ok();
            // TMDB may have a live-action show of the same name.
            if let Some(id) = id
                && named
                && item.category == Category::Anime
                && id.kind == MediaKind::Show
                && !found.contains(&id.numeric)
            {
                found.push(id.numeric);
            }
        }
    }
    Ok(found)
}

/// `title` without what two providers may write differently: case, spacing
/// and punctuation.
fn plain(title: &str) -> String {
    let lower = title.to_lowercase();
    let words = lower.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `seeds` and every entry the sequel and prequel links lead to from them.
async fn linked(
    provider: &dyn MetadataProvider,
    seeds: Vec<i32>,
) -> Result<Entries, MetadataError> {
    let mut all: BTreeMap<i32, AnimeEntry> = BTreeMap::new();
    let mut asked: HashSet<i32> = seeds.iter().copied().collect();
    let mut next = seeds.clone();
    let mut rounds = 0;
    while !next.is_empty() && rounds < MAX_ROUNDS {
        rounds += 1;
        let mut found = Vec::new();
        for ids in next.chunks(MAX_ENTRIES) {
            found.extend(provider.anime_entries(ids).await?);
        }
        next = found
            .iter()
            .flat_map(|e| e.neighbours.iter().copied())
            .filter(|id| asked.insert(*id))
            .collect();
        all.extend(found.into_iter().map(|e| (e.id, e)));
    }
    let seeds: Vec<i32> = seeds
        .into_iter()
        .filter(|id| all.contains_key(id))
        .collect();
    let unclear = match seeds.first() {
        None => Some(HeldReason::NoMatch),
        Some(_) if !next.is_empty() => Some(HeldReason::SeveralMatches),
        Some(first) => {
            let one = connected(&all, *first);
            let whole = seeds.iter().all(|id| one.contains(id));
            (!whole).then_some(HeldReason::SeveralMatches)
        }
    };
    Ok(Entries {
        all: all.into_values().collect(),
        unclear,
    })
}

/// The entries linked to `from`, whichever of the two names the other.
fn connected(all: &BTreeMap<i32, AnimeEntry>, from: i32) -> HashSet<i32> {
    let mut seen = HashSet::from([from]);
    let mut next = vec![from];
    while let Some(id) = next.pop() {
        for (other, entry) in all {
            let named = all.get(&id).is_some_and(|e| e.neighbours.contains(other));
            if (named || entry.neighbours.contains(&id)) && seen.insert(*other) {
                next.push(*other);
            }
        }
    }
    seen
}

/// Place each of `episodes`, all of one TMDB `season`, in one of `entries`,
/// as things stand at `now`.
pub fn place(
    season: i32,
    episodes: &[EpisodeInfo],
    entries: &Entries,
    now: DateTime<Utc>,
) -> Vec<Part> {
    let mut listed: Vec<(i32, Option<NaiveDate>)> = episodes
        .iter()
        .filter_map(|e| {
            let date = e.air_date.as_deref().and_then(|d| d.parse().ok());
            Some((i32::try_from(e.episode_number).ok()?, date))
        })
        .collect();
    listed.sort_unstable_by_key(|(number, _)| *number);
    listed.dedup_by_key(|(number, _)| *number);

    let fits: Vec<&AnimeEntry> = entries.all.iter().filter(|e| fits(season, e)).collect();
    let aired_in = |date: NaiveDate| -> Result<i32, HeldReason> {
        let mut airing = fits.iter().filter(|e| airing_on(e, date));
        match (airing.next(), airing.next()) {
            (Some(entry), None) => Ok(entry.id),
            (Some(_), Some(_)) => Err(HeldReason::SeveralMatches),
            (None, _) => Err(HeldReason::NoMatch),
        }
    };
    let placed: Vec<(i32, Option<NaiveDate>, Result<i32, HeldReason>)> = listed
        .into_iter()
        .map(|(number, date)| {
            let entry = match (entries.unclear, date) {
                (Some(reason), _) => Err(reason),
                (None, None) => Err(HeldReason::NoAirDate),
                (None, Some(date)) => aired_in(date),
            };
            (number, date, entry)
        })
        .collect();

    let mut in_entry: HashMap<i32, Vec<NaiveDate>> = HashMap::new();
    for (_, date, entry) in &placed {
        if let (Some(date), Ok(id)) = (date, entry) {
            in_entry.entry(*id).or_default().push(*date);
        }
    }
    let agreed: HashSet<i32> = fits
        .iter()
        .filter(|e| in_entry.get(&e.id).is_some_and(|d| agrees(e, d, now)))
        .map(|e| e.id)
        .collect();

    let mut count: HashMap<i32, i32> = HashMap::new();
    let mut parts: Vec<Part> = Vec::new();
    for (number, _, entry) in placed {
        let outcome = match entry {
            Ok(entry) if agreed.contains(&entry) => {
                let so_far = count.entry(entry).or_default();
                *so_far += 1;
                Outcome::Entry {
                    entry,
                    number: *so_far,
                }
            }
            Ok(_) => Outcome::Unplaced {
                reason: HeldReason::Numbering,
            },
            Err(reason) => Outcome::Unplaced { reason },
        };
        let continued = parts.last_mut().filter(|part| {
            let next = part.last.checked_add(1) == Some(number);
            next && match (&part.outcome, &outcome) {
                (
                    Outcome::Entry {
                        entry,
                        number: from,
                    },
                    Outcome::Entry {
                        entry: same,
                        number: at,
                    },
                ) => entry == same && from + (number - part.first) == *at,
                (one, other) => one == other,
            }
        });
        match continued {
            Some(part) => part.last = number,
            None => parts.push(Part {
                first: number,
                last: number,
                outcome,
            }),
        }
    }
    parts
}

/// Whether `entry` may hold episodes of `season`. A movie holds none, and
/// season 0 is only ever in an entry for specials: a special airs while a
/// season does, and is no episode of it.
fn fits(season: i32, entry: &AnimeEntry) -> bool {
    match entry.format {
        Some(MediaFormat::Movie) => false,
        Some(MediaFormat::Special | MediaFormat::Ova) => true,
        _ => season != SPECIALS,
    }
}

fn airing_on(entry: &AnimeEntry, date: NaiveDate) -> bool {
    let day = Days::new(SAME_AIR_DATE);
    entry.run.is_some_and(|(from, to)| {
        let from = from.checked_sub_days(day).unwrap_or(from);
        let to = to.map(|to| to.checked_add_days(day).unwrap_or(to));
        date >= from && to.is_none_or(|to| date <= to)
    })
}

/// Whether `entry` has the episodes that aired on `dates`, in their order:
/// as many as its total, or, while it is airing, as many so far.
fn agrees(entry: &AnimeEntry, dates: &[NaiveDate], now: DateTime<Utc>) -> bool {
    if !dates.is_sorted() {
        return false;
    }
    let count = |dates: usize| u32::try_from(dates).unwrap_or(u32::MAX);
    let listed = count(dates.len());
    if entry.episodes.is_some_and(|total| listed >= total) {
        return entry.episodes == Some(listed);
    }
    let Some(next) = entry.next_airing.and_then(|next| next.next_after(now)) else {
        return false;
    };
    let today = now.date_naive();
    let day = Days::new(SAME_AIR_DATE);
    let by = |last: Option<NaiveDate>| {
        let last = last.unwrap_or(today);
        count(dates.iter().filter(|d| **d <= last).count())
    };
    let aired = next.saturating_sub(1);
    (by(today.checked_sub_days(day))..=by(today.checked_add_days(day))).contains(&aired)
}
