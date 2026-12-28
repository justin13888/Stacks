//! TMDB and AniList with only the titles a test gives them, for the anime
//! matcher and what is built on it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Days, NaiveDate, Utc};
use stacks_core::entity::enums::{Category, MediaFormat};
use stacks_core::media::anilist::{AnimeEntry, NextAiring};
use stacks_core::media::catalog::MediaSnapshot;
use stacks_core::media::models::{
    EpisodeInfo, Freshness, MediaDetails, MediaWithUserState, SeasonInfo,
};
use stacks_core::media::provider::MetadataFuture;
use stacks_core::media::{
    DiscoverCategory, MediaId, MediaKind, MetadataError, MetadataErrorKind, MetadataPage,
    MetadataProvider, Operation, Provider, SeasonDetails, TitleDetails, UnavailableCause,
};

pub fn day(s: &str) -> NaiveDate {
    s.parse().expect("a date")
}

pub fn instant(s: &str) -> DateTime<Utc> {
    s.parse().expect("an instant")
}

/// `count` episodes from `first` on, one a week from `from`.
pub fn weekly(first: u32, count: u32, from: &str) -> Vec<EpisodeInfo> {
    let from = day(from);
    (0..count)
        .map(|n| {
            episode(
                first + n,
                from.checked_add_days(Days::new(u64::from(n) * 7)),
            )
        })
        .collect()
}

pub fn episode(number: u32, air_date: Option<NaiveDate>) -> EpisodeInfo {
    EpisodeInfo {
        season_number: 0,
        episode_number: number,
        absolute_number: None,
        name: None,
        overview: None,
        air_date: air_date.map(|d| d.to_string()),
        runtime_minutes: None,
        still_url: None,
        rating: None,
    }
}

/// A finished TV entry.
pub fn entry(id: i32, title: &str, run: (&str, &str), episodes: u32) -> AnimeEntry {
    AnimeEntry {
        id,
        format: Some(MediaFormat::Tv),
        titles: vec![title.to_owned()],
        run: Some((day(run.0), Some(day(run.1)))),
        episodes: Some(episodes),
        next_airing: None,
        neighbours: Vec::new(),
    }
}

/// An entry still airing, whose episode `next` comes at `at`.
pub fn airing(id: i32, title: &str, from: &str, next: i32, at: &str) -> AnimeEntry {
    AnimeEntry {
        run: Some((day(from), None)),
        episodes: None,
        next_airing: Some(NextAiring {
            episode: Some(next),
            airing_at: Some(instant(at).timestamp()),
        }),
        ..entry(id, title, (from, from), 1)
    }
}

/// Entries that continue one another, in order.
pub fn chain(mut entries: Vec<AnimeEntry>) -> Vec<AnimeEntry> {
    let ids: Vec<i32> = entries.iter().map(|e| e.id).collect();
    for (at, entry) in entries.iter_mut().enumerate() {
        entry.neighbours.extend(at.checked_sub(1).map(|i| ids[i]));
        entry.neighbours.extend(ids.get(at + 1));
    }
    entries
}

/// A TMDB show with its seasons.
#[derive(Clone)]
pub struct Show {
    pub title: String,
    pub anime: bool,
    pub seasons: BTreeMap<u32, Vec<EpisodeInfo>>,
}

#[derive(Default)]
pub struct Titles {
    pub shows: BTreeMap<i32, Show>,
    pub entries: Vec<AnimeEntry>,
    pub down: Option<Provider>,
    /// The provider that refuses, and for how long it says to wait.
    pub limited: Option<(Provider, Duration)>,
    /// How often each provider was asked.
    pub asked: BTreeMap<&'static str, usize>,
}

#[derive(Clone, Default)]
pub struct Providers(Arc<Mutex<Titles>>);

impl Providers {
    pub fn with<T>(&self, f: impl FnOnce(&mut Titles) -> T) -> T {
        f(&mut self.0.lock().expect("no test panicked"))
    }

    pub fn add_show(&self, id: i32, title: &str, seasons: Vec<(u32, Vec<EpisodeInfo>)>) {
        let show = Show {
            title: title.to_owned(),
            anime: true,
            seasons: seasons.into_iter().collect(),
        };
        self.with(|t| t.shows.insert(id, show));
    }

    pub fn add_entries(&self, entries: Vec<AnimeEntry>) {
        self.with(|t| t.entries.extend(entries));
    }

    pub fn down(&self, provider: Option<Provider>) {
        self.with(|t| t.down = provider);
    }

    fn ask(&self, provider: Provider, op: Operation) -> Result<(), MetadataError> {
        self.with(|t| {
            *t.asked.entry(provider.as_str()).or_default() += 1;
            let kind = match (t.down, t.limited) {
                (Some(down), _) if down == provider => {
                    MetadataErrorKind::Unavailable(UnavailableCause::Status(503))
                }
                (_, Some((limited, wait))) if limited == provider => {
                    MetadataErrorKind::RateLimited {
                        retry_after: Some(wait),
                    }
                }
                _ => return Ok(()),
            };
            Err(MetadataError::new(provider, op, kind))
        })
    }

    /// A title's name, whether it is an anime, and its seasons.
    fn title(&self, id: &MediaId) -> Option<(String, bool, Vec<SeasonInfo>, Option<i32>)> {
        self.with(|t| match id.provider {
            Provider::Tmdb => {
                let show = t.shows.get(&id.numeric)?;
                let seasons = show.seasons.iter().map(|(n, e)| season_info(*n, e));
                Some((show.title.clone(), show.anime, seasons.collect(), None))
            }
            Provider::AniList => {
                let entry = t.entries.iter().find(|e| e.id == id.numeric)?;
                let count = entry.episodes.and_then(|n| i32::try_from(n).ok());
                Some((entry.titles[0].clone(), true, Vec::new(), count))
            }
        })
    }
}

fn season_info(number: u32, episodes: &[EpisodeInfo]) -> SeasonInfo {
    SeasonInfo {
        season_number: number,
        name: None,
        overview: None,
        air_date: episodes.first().and_then(|e| e.air_date.clone()),
        poster_url: None,
        episode_count: u32::try_from(episodes.len()).ok(),
    }
}

fn item(id: &MediaId, title: &str, anime: bool) -> MediaWithUserState {
    MediaWithUserState {
        cameo_media_id: id.to_string(),
        title: title.to_owned(),
        original_title: None,
        romaji_title: None,
        kind: id.kind,
        category: match anime {
            true => Category::Anime,
            false => Category::Series,
        },
        year: None,
        overview: None,
        poster_url: None,
        backdrop_url: None,
        genres: Vec::new(),
        rating: None,
        episode_count: None,
        watch_status: None,
        rewatching: false,
        score: None,
        is_favorite: false,
    }
}

fn page(items: Vec<MediaWithUserState>) -> MetadataPage<MediaWithUserState> {
    MetadataPage {
        items,
        page: 1,
        has_next: false,
        unavailable: Vec::new(),
    }
}

impl MetadataProvider for Providers {
    fn search<'a>(
        &'a self,
        provider: Provider,
        query: &'a str,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async move {
            self.ask(provider, Operation::Search)?;
            let query = query.to_lowercase();
            // A search finds more than what was meant.
            let hit = |title: &str| title.to_lowercase().contains(&query);
            Ok(page(self.with(|t| match provider {
                Provider::Tmdb => {
                    let hits = t.shows.iter().filter(|(_, s)| hit(&s.title));
                    hits.map(|(id, s)| {
                        let id = MediaId::new(provider, MediaKind::Show, *id);
                        item(&id, &s.title, s.anime)
                    })
                    .collect()
                }
                Provider::AniList => {
                    let hits = t.entries.iter().filter(|e| hit(&e.titles[0]));
                    hits.map(|e| {
                        let kind = match e.format {
                            Some(MediaFormat::Movie) => MediaKind::Movie,
                            _ => MediaKind::Show,
                        };
                        item(&MediaId::new(provider, kind, e.id), &e.titles[0], true)
                    })
                    .collect()
                }
            })))
        })
    }

    fn details<'a>(&'a self, id: &'a MediaId) -> MetadataFuture<'a, TitleDetails> {
        Box::pin(async move {
            self.ask(id.provider, Operation::Details)?;
            let (title, anime, seasons, count) = self.title(id).ok_or_else(|| {
                MetadataError::new(id.provider, Operation::Details, MetadataErrorKind::NotFound)
            })?;
            let mut snapshot = MediaSnapshot::placeholder(id);
            snapshot.title.clone_from(&title);
            snapshot.episode_count = count;
            if anime {
                snapshot.genres = vec!["Animation".into()];
                snapshot.origin_countries = vec!["JP".into()];
            }
            Ok(TitleDetails {
                detail: MediaDetails {
                    media: item(id, &title, anime),
                    format: None,
                    tagline: None,
                    runtime_minutes: None,
                    status: None,
                    homepage: None,
                    imdb_id: None,
                    number_of_seasons: None,
                    in_production: None,
                    freshness: Freshness::live(),
                },
                snapshot,
                seasons,
            })
        })
    }

    fn season<'a>(&'a self, id: &'a MediaId, season: u32) -> MetadataFuture<'a, SeasonDetails> {
        Box::pin(async move {
            self.ask(id.provider, Operation::Season)?;
            let episodes = self.with(|t| t.shows.get(&id.numeric)?.seasons.get(&season).cloned());
            let mut episodes = episodes.ok_or_else(|| {
                MetadataError::new(id.provider, Operation::Season, MetadataErrorKind::NotFound)
            })?;
            for episode in &mut episodes {
                episode.season_number = season;
            }
            Ok(SeasonDetails {
                season: season_info(season, &episodes),
                episodes,
                next_airing: None,
            })
        })
    }

    fn recommendations<'a>(
        &'a self,
        _id: &'a MediaId,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async { Ok(page(Vec::new())) })
    }

    fn feed<'a>(
        &'a self,
        _provider: Provider,
        _feed: DiscoverCategory,
        _kind: MediaKind,
        _page: u32,
    ) -> MetadataFuture<'a, MetadataPage<MediaWithUserState>> {
        Box::pin(async { Ok(page(Vec::new())) })
    }

    fn anime_entries<'a>(&'a self, ids: &'a [i32]) -> MetadataFuture<'a, Vec<AnimeEntry>> {
        Box::pin(async move {
            self.ask(Provider::AniList, Operation::Extras)?;
            Ok(self.with(|t| {
                let found = t.entries.iter().filter(|e| ids.contains(&e.id));
                found.cloned().collect()
            }))
        })
    }
}
