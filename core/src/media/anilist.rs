//! AniList shows as seasons and episodes, and the replies of Stacks' own
//! AniList queries.
//!
//! AniList has no seasons and lists no episodes: it models each cour as a
//! title of its own, numbered from episode 1. Stacks gives every AniList show
//! one season, [`SEASON`], holding episodes `1..=N`, so its episodes can be
//! logged, marked up to and counted like a TMDB show's. N is the show's
//! episode total; for a show still airing with no total, the episode before
//! the next one to air; otherwise it is unknown and the season is empty. A
//! synthesised episode carries only its number, which is also its absolute
//! number: no title or still, and no air date, except the next episode to
//! air, dated from its broadcast time when AniList has one. What has aired
//! is read from that next episode, not from dates (see [`aired`]).

mod credits;
mod entries;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;

pub(super) use credits::credits_selection;
pub use credits::{CharacterEdge, Edges, StaffEdge};
pub use entries::{AniListEntry, AnimeEntry, ENTRIES_QUERY, MAX_ENTRIES, PageData};

use super::catalog::MediaSnapshot;
use super::models::{EpisodeInfo, SeasonInfo};
use super::provider::SeasonDetails;
use crate::entity::enums::{MediaFormat, RefProvider};

/// The one season of an AniList show.
pub const SEASON: u32 = 1;

/// The most episodes a synthesised season holds. A larger count is taken
/// for a malformed reply and treated as unknown, so a bad upstream number
/// never turns into millions of episode rows.
pub const MAX_EPISODES: u32 = 10_000;

/// Stacks' own query for how many episodes an AniList show has: cameo's
/// details carry no `nextAiringEpisode` (justin13888/cameo#192).
pub const EPISODES_QUERY: &str = "query StacksAnimeEpisodes($id: Int) { \
    Media(id: $id, type: ANIME) { id episodes nextAiringEpisode { episode airingAt } } }";

/// The `data` of a reply to one of Stacks' own `Media(…)` queries.
#[derive(Debug, Deserialize)]
pub struct MediaData<T> {
    #[serde(rename = "Media")]
    pub media: Option<T>,
}

/// The fields Stacks' own AniList query adds to a title, which cameo's
/// details lack: the MAL id (cameo answers it only from a request of its
/// own), the next episode to air (justin13888/cameo#192,
/// justin13888/cameo#193), and the cast and crew (see
/// [`credits`](Self::credits)).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AniListExtras {
    pub id_mal: Option<i64>,
    pub next_airing_episode: Option<NextAiring>,
    pub characters: Option<Edges<CharacterEdge>>,
    pub staff: Option<Edges<StaffEdge>>,
}

impl AniListExtras {
    /// Fold the extras into a snapshot: the cast and crew, and the MAL id, as a
    /// ref.
    pub fn apply(&self, snap: &mut MediaSnapshot) {
        snap.credits = self.credits();
        if let Some(mal) = self.id_mal.filter(|id| *id > 0) {
            let mal = mal.to_string();
            if !snap
                .extra_refs
                .iter()
                .any(|(p, v)| *p == RefProvider::Mal && *v == mal)
            {
                snap.extra_refs.push((RefProvider::Mal, mal));
            }
        }
    }
}

/// AniList's next episode to air, for a show still airing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextAiring {
    pub episode: Option<i32>,
    /// When it airs, in seconds since the Unix epoch.
    pub airing_at: Option<i64>,
}

impl NextAiring {
    /// When the episode airs, when AniList gives a usable time.
    pub fn time(&self) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(self.airing_at?, 0)
    }

    /// The first episode that has not aired by `now`: the one named, or the
    /// one after it once its broadcast time has come.
    pub fn next_after(&self, now: DateTime<Utc>) -> Option<u32> {
        let number = u32::try_from(self.episode?).ok()?;
        let on_air = self.time().is_some_and(|t| t <= now);
        Some(number.saturating_add(u32::from(on_air)))
    }

    /// The UTC date the episode airs, when AniList gives a usable time.
    pub fn date(&self) -> Option<NaiveDate> {
        self.time().map(|t| t.date_naive())
    }
}

/// The reply to [`EPISODES_QUERY`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AniListEpisodes {
    /// Required, so a `Media` of nothing but `null`s is a malformed reply
    /// rather than a show whose count is unknown.
    pub id: i64,
    pub episodes: Option<i32>,
    pub next_airing_episode: Option<NextAiring>,
}

impl AniListEpisodes {
    /// The show's episode count, as [`episode_count`] settles it.
    pub fn count(&self) -> Option<u32> {
        episode_count(self.episodes, self.next_airing_episode)
    }

    /// The show's one season: [`season_details`] of its [`count`](Self::count),
    /// carrying the next episode to air, which is dated when the season lists
    /// it and AniList gives a usable time.
    pub fn season(&self) -> SeasonDetails {
        let mut season = season_details(self.count());
        season.next_airing = self.next_airing_episode;
        if let Some(next) = self.next_airing_episode
            && let Some(number) = next.episode.and_then(|n| u32::try_from(n).ok())
            && let Some(date) = next.date()
            && let Some(episode) = season
                .episodes
                .iter_mut()
                .find(|e| e.episode_number == number)
        {
            episode.air_date = Some(date.format("%Y-%m-%d").to_string());
        }
        season
    }
}

/// An AniList `MediaFormat` as a Stacks [`MediaFormat`].
pub(super) fn anilist_format(raw: &str) -> Option<MediaFormat> {
    Some(match raw.to_ascii_uppercase().as_str() {
        "TV" => MediaFormat::Tv,
        "TV_SHORT" => MediaFormat::TvShort,
        "MOVIE" => MediaFormat::Movie,
        "OVA" => MediaFormat::Ova,
        "ONA" => MediaFormat::Ona,
        "SPECIAL" => MediaFormat::Special,
        _ => return None,
    })
}

/// The numbers of a synthesised season's episodes that have aired by `now`.
///
/// AniList names the next episode to air: every episode before it has aired,
/// and it has once its broadcast time is not after `now`. The exact time is
/// compared, not its date, so an episode is never taken for aired hours
/// before it airs. A next episode without a usable time still bounds what
/// has aired. Only when no usable next episode is named has every listed
/// episode aired.
pub fn aired(season: &SeasonDetails, now: DateTime<Utc>) -> Vec<u32> {
    let bound = season.next_airing.and_then(|next| next.next_after(now));
    season
        .episodes
        .iter()
        .map(|e| e.episode_number)
        .filter(|n| bound.is_none_or(|bound| *n < bound))
        .collect()
}

/// How many episodes an AniList show's season holds: its `total` when
/// AniList knows it, else the episode before `next_airing` (zero when the
/// first has yet to air), else unknown.
pub fn episode_count(total: Option<i32>, next_airing: Option<NextAiring>) -> Option<u32> {
    let total = total.and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
    let aired = next_airing
        .and_then(|n| n.episode)
        .and_then(|n| u32::try_from(n).ok())
        .and_then(|n| n.checked_sub(1));
    total.or(aired).filter(|n| *n <= MAX_EPISODES)
}

/// The season summary of an AniList show holding `count` episodes.
pub fn season_summary(count: Option<u32>) -> SeasonInfo {
    SeasonInfo {
        season_number: SEASON,
        name: None,
        overview: None,
        air_date: None,
        poster_url: None,
        episode_count: count,
    }
}

/// The season of an AniList show holding `count` episodes, with each of
/// them; empty when the count is unknown.
pub fn season_details(count: Option<u32>) -> SeasonDetails {
    SeasonDetails {
        season: season_summary(count),
        next_airing: None,
        episodes: (1..=count.unwrap_or(0))
            .map(|n| EpisodeInfo {
                season_number: SEASON,
                episode_number: n,
                absolute_number: Some(n),
                name: None,
                overview: None,
                air_date: None,
                runtime_minutes: None,
                still_url: None,
                rating: None,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::id::{MediaId, MediaKind, Provider};

    fn next(episode: i32) -> Option<NextAiring> {
        Some(NextAiring {
            episode: Some(episode),
            airing_at: None,
        })
    }

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().expect("time")
    }

    fn episodes(count: Option<i32>, next_episode: i32, airing_at: Option<i64>) -> AniListEpisodes {
        AniListEpisodes {
            id: 1,
            episodes: count,
            next_airing_episode: Some(NextAiring {
                episode: Some(next_episode),
                airing_at,
            }),
        }
    }

    #[test]
    fn extras_add_the_mal_ref_once() {
        let mut snap =
            MediaSnapshot::placeholder(&MediaId::new(Provider::AniList, MediaKind::Show, 21));
        let extras = AniListExtras {
            id_mal: Some(21),
            ..Default::default()
        };
        extras.apply(&mut snap);
        assert_eq!(snap.extra_refs, vec![(RefProvider::Mal, "21".to_owned())]);
        // Applying twice does not duplicate the MAL ref.
        extras.apply(&mut snap);
        assert_eq!(snap.extra_refs.len(), 1);
        // A non-positive MAL id is no ref.
        let mut snap =
            MediaSnapshot::placeholder(&MediaId::new(Provider::AniList, MediaKind::Show, 21));
        let extras = AniListExtras {
            id_mal: Some(0),
            ..Default::default()
        };
        extras.apply(&mut snap);
        assert!(snap.extra_refs.is_empty());
    }

    #[test]
    fn the_reply_carries_the_next_airing_time() {
        let reply: AniListEpisodes = serde_json::from_value(serde_json::json!({
            "id": 1, "episodes": 12,
            "nextAiringEpisode": { "episode": 5, "airingAt": 1_794_063_600 },
        }))
        .expect("reply");
        assert_eq!(reply, episodes(Some(12), 5, Some(1_794_063_600)));
    }

    #[test]
    fn the_next_episode_is_dated_from_its_airing_time() {
        // 2026-11-07T15:00:00Z.
        let season = episodes(Some(12), 5, Some(1_794_063_600)).season();
        assert_eq!(season.episodes.len(), 12);
        let dated: Vec<(u32, &str)> = season
            .episodes
            .iter()
            .filter_map(|e| Some((e.episode_number, e.air_date.as_deref()?)))
            .collect();
        assert_eq!(dated, [(5, "2026-11-07")]);
        // Without a total the next episode is not listed, so nothing is dated.
        let season = episodes(None, 5, Some(1_794_063_600)).season();
        assert_eq!(season.episodes.len(), 4);
        assert!(season.episodes.iter().all(|e| e.air_date.is_none()));
        // An unusable time dates nothing.
        let season = episodes(Some(12), 5, Some(i64::MAX)).season();
        assert!(season.episodes.iter().all(|e| e.air_date.is_none()));
    }

    #[test]
    fn episodes_before_the_next_to_air_have_aired() {
        // Episode 5 airs at 2026-11-07T15:00:00Z.
        let airing = episodes(Some(12), 5, Some(1_794_063_600)).season();
        assert_eq!(aired(&airing, at("2026-11-01T00:00:00Z")), [1, 2, 3, 4]);
        // Once its broadcast time comes, it has aired too, and the episodes
        // after it still have not.
        assert_eq!(aired(&airing, at("2026-11-07T15:00:00Z")), [1, 2, 3, 4, 5]);
        // Nothing named next: every listed episode has aired.
        let finished = season_details(Some(3));
        assert_eq!(aired(&finished, at("2026-11-01T00:00:00Z")), [1, 2, 3]);
        // The first episode is next to air: none has.
        assert!(
            aired(
                &episodes(Some(2), 1, None).season(),
                at("2026-11-01T00:00:00Z")
            )
            .is_empty()
        );
    }

    #[test]
    fn the_next_episode_has_not_aired_earlier_on_its_broadcast_day() {
        // Episode 5 airs at 15:00 UTC: its date has come hours before it.
        let airing = episodes(Some(12), 5, Some(1_794_063_600)).season();
        assert_eq!(aired(&airing, at("2026-11-07T00:00:00Z")), [1, 2, 3, 4]);
        assert_eq!(aired(&airing, at("2026-11-07T14:59:59Z")), [1, 2, 3, 4]);
    }

    #[test]
    fn a_next_episode_without_a_usable_time_still_bounds_what_has_aired() {
        let now = at("2026-11-07T00:00:00Z");
        for airing_at in [None, Some(i64::MAX)] {
            let airing = episodes(Some(12), 5, airing_at).season();
            assert_eq!(aired(&airing, now), [1, 2, 3, 4], "{airing_at:?}");
        }
    }

    #[test]
    fn the_total_wins_then_the_next_airing_episode() {
        assert_eq!(episode_count(Some(26), None), Some(26));
        assert_eq!(episode_count(Some(26), next(5)), Some(26));
        assert_eq!(episode_count(None, next(5)), Some(4));
        assert_eq!(episode_count(Some(0), next(5)), Some(4));
        // The first episode has yet to air: known, and none.
        assert_eq!(episode_count(None, next(1)), Some(0));
    }

    #[test]
    fn an_unknown_or_absurd_count_is_unknown() {
        assert_eq!(episode_count(None, None), None);
        assert_eq!(episode_count(None, Some(NextAiring::default())), None);
        assert_eq!(episode_count(Some(-3), next(0)), None);
        assert_eq!(episode_count(Some(-3), next(-2)), None);
        assert_eq!(episode_count(Some(10_000), None), Some(10_000));
        assert_eq!(episode_count(Some(10_001), None), None);
        assert_eq!(episode_count(None, next(i32::MAX)), None);
    }

    #[test]
    fn a_season_numbers_its_episodes_continuously() {
        let season = season_details(Some(3));
        assert_eq!(season.season.season_number, 1);
        assert_eq!(season.season.episode_count, Some(3));
        let numbers: Vec<(u32, u32, Option<u32>)> = season
            .episodes
            .iter()
            .map(|e| (e.season_number, e.episode_number, e.absolute_number))
            .collect();
        assert_eq!(numbers, [(1, 1, Some(1)), (1, 2, Some(2)), (1, 3, Some(3))]);
        assert!(
            season
                .episodes
                .iter()
                .all(|e| e.name.is_none() && e.air_date.is_none())
        );
    }

    #[test]
    fn an_unknown_count_is_an_empty_season() {
        let season = season_details(None);
        assert_eq!(season.season.season_number, 1);
        assert_eq!(season.season.episode_count, None);
        assert!(season.episodes.is_empty());
        assert_eq!(season_details(Some(0)).episodes.len(), 0);
    }
}
