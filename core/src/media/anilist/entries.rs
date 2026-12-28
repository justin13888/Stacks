//! AniList entries as [`anime_match`](crate::media::anime_match) reads them:
//! when each ran, how many episodes it has, and which entries it continues.

use chrono::{Months, NaiveDate};
use serde::Deserialize;

use super::{MAX_EPISODES, NextAiring};
use crate::entity::enums::MediaFormat;
use crate::media::mapping::anilist_format;

/// Stacks' own query for the entries an anime's seasons are matched to.
/// `relationType` names what the *other* entry is.
pub const ENTRIES_QUERY: &str = "query StacksAnimeEntries($ids: [Int]) { \
    Page(page: 1, perPage: 50) { media(id_in: $ids, type: ANIME) { \
        id format status episodes title { romaji english native } \
        startDate { year month day } endDate { year month day } \
        nextAiringEpisode { episode airingAt } \
        relations { edges { relationType(version: 2) node { id type } } } } } }";

/// The most entries [`ENTRIES_QUERY`] answers for: one of AniList's pages.
pub const MAX_ENTRIES: usize = 50;

/// The `data` of a reply to a `Page { media(…) }` query.
#[derive(Debug, Deserialize)]
pub struct PageData<T> {
    #[serde(rename = "Page")]
    pub page: Option<MediaPage<T>>,
}

#[derive(Debug, Deserialize)]
pub struct MediaPage<T> {
    pub media: Option<Vec<T>>,
}

/// One entry of the reply to [`ENTRIES_QUERY`].
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AniListEntry {
    id: i32,
    format: Option<String>,
    status: Option<String>,
    episodes: Option<i32>,
    title: Option<EntryTitle>,
    start_date: Option<FuzzyDate>,
    end_date: Option<FuzzyDate>,
    next_airing_episode: Option<NextAiring>,
    relations: Option<Relations>,
}

#[derive(Debug, Clone, Deserialize)]
struct EntryTitle {
    romaji: Option<String>,
    english: Option<String>,
    native: Option<String>,
}

/// A date of AniList's, any part of which may be unknown.
#[derive(Debug, Clone, Copy, Deserialize)]
struct FuzzyDate {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
}

impl FuzzyDate {
    /// The first day it may mean.
    fn first(self) -> Option<NaiveDate> {
        let month = self.month.unwrap_or(1);
        NaiveDate::from_ymd_opt(self.year?, month, self.day.unwrap_or(1))
    }

    /// The last day it may mean.
    fn last(self) -> Option<NaiveDate> {
        let year = self.year?;
        let month = self.month.unwrap_or(12);
        match self.day {
            Some(day) => NaiveDate::from_ymd_opt(year, month, day),
            None => NaiveDate::from_ymd_opt(year, month, 1)?
                .checked_add_months(Months::new(1))?
                .pred_opt(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Relations {
    edges: Option<Vec<Option<Relation>>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Relation {
    relation_type: Option<String>,
    node: Option<RelatedNode>,
}

#[derive(Debug, Clone, Deserialize)]
struct RelatedNode {
    id: i32,
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// An AniList entry, as far as a show's seasons are matched to it.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimeEntry {
    pub id: i32,
    pub format: Option<MediaFormat>,
    pub titles: Vec<String>,
    /// The first and last days it ran, the last `None` while it is to come.
    /// `None` when AniList does not say enough to tell what it contains.
    pub run: Option<(NaiveDate, Option<NaiveDate>)>,
    /// Its total, when AniList knows it.
    pub episodes: Option<u32>,
    pub next_airing: Option<NextAiring>,
    /// The entries it continues, and those that continue it.
    pub neighbours: Vec<i32>,
}

impl From<AniListEntry> for AnimeEntry {
    fn from(e: AniListEntry) -> Self {
        let episodes = e
            .episodes
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (1..=MAX_EPISODES).contains(n));
        let started = e.start_date.and_then(FuzzyDate::first);
        let ended = e.end_date.and_then(FuzzyDate::last);
        let to_come = matches!(
            e.status.as_deref(),
            Some("RELEASING" | "HIATUS" | "NOT_YET_RELEASED")
        );
        let run = started.and_then(|from| match ended {
            Some(to) => Some((from, Some(to))),
            None if to_come => Some((from, None)),
            // A single episode ends on the day it starts.
            None if episodes == Some(1) => Some((from, e.start_date?.last())),
            None => None,
        });
        let titles = e.title.map(|t| [t.english, t.romaji, t.native]);
        let edges = e.relations.and_then(|r| r.edges).unwrap_or_default();
        Self {
            id: e.id,
            format: e.format.as_deref().and_then(anilist_format),
            titles: titles.into_iter().flatten().flatten().collect(),
            run,
            episodes,
            next_airing: e.next_airing_episode,
            neighbours: edges
                .into_iter()
                .flatten()
                .filter(|r| matches!(r.relation_type.as_deref(), Some("PREQUEL" | "SEQUEL")))
                .filter_map(|r| r.node)
                .filter(|n| n.kind.as_deref() == Some("ANIME"))
                .map(|n| n.id)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn entry(fields: Value) -> AnimeEntry {
        let mut whole = json!({ "id": 7 });
        for (key, value) in fields.as_object().expect("an object") {
            whole[key] = value.clone();
        }
        let read: AniListEntry = serde_json::from_value(whole).expect("an entry");
        read.into()
    }

    fn day(s: &str) -> NaiveDate {
        s.parse().expect("a date")
    }

    fn date(y: i32, m: Option<u32>, d: Option<u32>) -> Value {
        json!({ "year": y, "month": m, "day": d })
    }

    #[test]
    fn an_entry_ran_on_the_days_its_dates_may_mean() {
        let run = |start: &Value, end: &Value, status: &str, episodes: Option<i32>| {
            entry(json!({
                "startDate": start, "endDate": end, "status": status, "episodes": episodes,
            }))
            .run
        };
        let whole = date(2018, Some(7), Some(23));
        let unknown = json!({ "year": null, "month": null, "day": null });
        let day_of_end = date(2018, Some(10), Some(15));
        let month_of_end = date(2018, Some(12), None);
        let year_of_end = date(2019, None, None);
        let many = Some(12);
        let cases = [
            (&day_of_end, "FINISHED", many, Some(Some("2018-10-15"))),
            (&month_of_end, "FINISHED", many, Some(Some("2018-12-31"))),
            (&year_of_end, "FINISHED", many, Some(Some("2019-12-31"))),
            (&unknown, "RELEASING", None, Some(None)),
            (&unknown, "NOT_YET_RELEASED", None, Some(None)),
            (&unknown, "FINISHED", Some(1), Some(Some("2018-07-23"))),
            (&unknown, "FINISHED", many, None),
            (&unknown, "CANCELLED", None, None),
        ];
        for (end, status, episodes, want) in cases {
            let want = want.map(|to| (day("2018-07-23"), to.map(day)));
            assert_eq!(run(&whole, end, status, episodes), want, "{status} {end}");
        }
        assert_eq!(run(&unknown, &unknown, "RELEASING", None), None);
        let partial = run(
            &date(2018, None, None),
            &date(2018, Some(2), None),
            "",
            None,
        );
        assert_eq!(partial, Some((day("2018-01-01"), Some(day("2018-02-28")))));
    }

    #[test]
    fn an_entry_names_the_anime_before_and_after_it() {
        let edge = |relation: &str, id: i32, kind: &str| json!({ "relationType": relation, "node": { "id": id, "type": kind } });
        let found = entry(json!({
            "format": "TV", "episodes": 0,
            "title": { "romaji": "Shingeki no Kyojin", "english": null, "native": "進撃の巨人" },
            "relations": { "edges": [
                edge("PREQUEL", 1, "ANIME"), edge("SEQUEL", 2, "ANIME"),
                edge("ADAPTATION", 3, "MANGA"), edge("SIDE_STORY", 4, "ANIME"),
                edge("PREQUEL", 5, "MANGA"), null,
            ] },
        }));
        assert_eq!(found.neighbours, [1, 2]);
        assert_eq!(found.titles, ["Shingeki no Kyojin", "進撃の巨人"]);
        assert_eq!(
            (found.format, found.episodes),
            (Some(MediaFormat::Tv), None)
        );
    }
}
