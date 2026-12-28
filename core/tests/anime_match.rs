//! Which AniList entry each episode of a TMDB season is placed in, and what is
//! left unplaced because nothing exact decides it.

#[path = "common/anime.rs"]
#[allow(dead_code)]
mod anime;

use anime::{Providers, airing, chain, entry, episode, instant, weekly};
use stacks_core::entity::enums::{HeldReason, MediaFormat};
use stacks_core::media::Provider;
use stacks_core::media::anilist::{AnimeEntry, MAX_ENTRIES};
use stacks_core::media::anime_match::{Entries, Outcome, Part, entries, place};
use stacks_core::media::models::EpisodeInfo;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TITLE: &str = "Attack on Titan";

/// Season 3 as AniList has it, in the show's whole run.
fn attack_on_titan() -> Vec<AnimeEntry> {
    chain(vec![
        entry(16498, TITLE, ("2013-04-07", "2013-09-29"), 25),
        entry(
            20958,
            "Attack on Titan Season 2",
            ("2017-04-01", "2017-06-17"),
            12,
        ),
        entry(
            99147,
            "Attack on Titan Season 3",
            ("2018-07-23", "2018-10-15"),
            12,
        ),
        entry(
            104578,
            "Attack on Titan Season 3 Part 2",
            ("2019-04-29", "2019-07-01"),
            10,
        ),
    ])
}

fn two_parts() -> Vec<EpisodeInfo> {
    let mut season = weekly(1, 12, "2018-07-23");
    season.extend(weekly(13, 10, "2019-04-29"));
    season
}

fn placed(first: i32, last: i32, entry: i32, number: i32) -> Part {
    Part {
        first,
        last,
        outcome: Outcome::Entry { entry, number },
    }
}

fn unplaced(first: i32, last: i32, reason: HeldReason) -> Part {
    Part {
        first,
        last,
        outcome: Outcome::Unplaced { reason },
    }
}

struct Case {
    name: &'static str,
    entries: Vec<AnimeEntry>,
    /// The AniList id that is known.
    exact: Option<i32>,
    season: i32,
    episodes: Vec<EpisodeInfo>,
    want: Vec<Part>,
}

/// Every case is as of this day.
const NOW: &str = "2024-02-08T12:00:00Z";

fn of_format(mut entry: AnimeEntry, format: MediaFormat) -> AnimeEntry {
    entry.format = Some(format);
    entry
}

fn cases() -> Vec<Case> {
    use HeldReason::{NoAirDate, NoMatch, Numbering, SeveralMatches};
    let case = |name, entries, season, episodes, want| Case {
        name,
        entries,
        exact: None,
        season,
        episodes,
        want,
    };
    // Six episodes are out, and the seventh comes the day after tomorrow.
    let simulcast = || airing(7, TITLE, "2024-01-05", 7, "2024-02-10T15:00:00Z");
    let remake = || {
        vec![
            entry(1, TITLE, ("2001-07-05", "2001-12-27"), 26),
            entry(2, TITLE, ("2019-04-06", "2019-09-21"), 25),
        ]
    };
    let undated = |numbers: std::ops::RangeInclusive<u32>| -> Vec<EpisodeInfo> {
        numbers.map(|n| episode(n, None)).collect()
    };
    let ova = |id, on: &str| {
        let special = entry(id, "Attack on Titan OVA", (on, on), 1);
        of_format(special, MediaFormat::Ova)
    };
    vec![
        case(
            "a season in one entry",
            attack_on_titan(),
            1,
            weekly(1, 25, "2013-04-07"),
            vec![placed(1, 25, 16498, 1)],
        ),
        case(
            "a season split into two parts",
            attack_on_titan(),
            3,
            two_parts(),
            vec![placed(1, 12, 99147, 1), placed(13, 22, 104578, 1)],
        ),
        case(
            "a day apart, as another time zone has it",
            attack_on_titan(),
            2,
            weekly(1, 12, "2017-03-31"),
            vec![placed(1, 12, 20958, 1)],
        ),
        case(
            "a season that does not count from 1",
            attack_on_titan(),
            2,
            weekly(26, 12, "2017-04-01"),
            vec![placed(26, 37, 20958, 1)],
        ),
        case(
            "specials, each in its own entry and never in the season that was airing",
            chain(vec![
                entry(16498, TITLE, ("2013-04-07", "2013-09-29"), 25),
                ova(18397, "2013-12-09"),
                ova(18398, "2014-04-09"),
            ]),
            0,
            vec![
                episode(1, Some(anime::day("2013-06-01"))),
                episode(2, Some(anime::day("2013-12-09"))),
                episode(3, Some(anime::day("2014-04-09"))),
            ],
            vec![
                unplaced(1, 1, NoMatch),
                placed(2, 2, 18397, 1),
                placed(3, 3, 18398, 1),
            ],
        ),
        case(
            "an entry still airing without a total",
            vec![simulcast()],
            1,
            weekly(1, 12, "2024-01-05"),
            vec![placed(1, 12, 7, 1)],
        ),
        case(
            "an entry still airing whose total is known",
            vec![AnimeEntry {
                episodes: Some(12),
                ..simulcast()
            }],
            1,
            // TMDB lists what is out.
            weekly(1, 6, "2024-01-05"),
            vec![placed(1, 6, 7, 1)],
        ),
        case(
            "an entry still airing with more episodes out than TMDB has",
            vec![airing(7, TITLE, "2024-01-05", 9, "2024-02-10T15:00:00Z")],
            1,
            weekly(1, 12, "2024-01-05"),
            vec![unplaced(1, 12, Numbering)],
        ),
        case(
            "an entry still airing that nothing counts",
            vec![AnimeEntry {
                next_airing: None,
                ..simulcast()
            }],
            1,
            weekly(1, 12, "2024-01-05"),
            vec![unplaced(1, 12, Numbering)],
        ),
        case(
            "two entries with overlapping dates",
            chain(vec![
                entry(1, TITLE, ("2020-01-05", "2020-06-21"), 25),
                entry(2, "Attack on Titan Side", ("2020-04-05", "2020-06-21"), 12),
            ]),
            1,
            weekly(1, 25, "2020-01-05"),
            vec![unplaced(1, 13, Numbering), unplaced(14, 25, SeveralMatches)],
        ),
        case(
            "missing air dates",
            attack_on_titan(),
            1,
            undated(1..=25),
            vec![unplaced(1, 25, NoAirDate)],
        ),
        case(
            "one missing air date, which leaves the count short",
            attack_on_titan(),
            2,
            {
                let mut season = weekly(1, 12, "2017-04-01");
                season[4].air_date = None;
                season
            },
            vec![
                unplaced(1, 4, Numbering),
                unplaced(5, 5, NoAirDate),
                unplaced(6, 12, Numbering),
            ],
        ),
        case(
            "an entry whose dates AniList does not have",
            vec![AnimeEntry {
                run: None,
                ..entry(1, TITLE, ("2020-01-05", "2020-06-21"), 12)
            }],
            1,
            weekly(1, 12, "2020-01-05"),
            vec![unplaced(1, 12, NoMatch)],
        ),
        case(
            "a remake with the same title",
            remake(),
            1,
            weekly(1, 25, "2019-04-06"),
            vec![unplaced(1, 25, SeveralMatches)],
        ),
        Case {
            exact: Some(2),
            ..case(
                "a remake whose id is known",
                remake(),
                1,
                weekly(1, 25, "2019-04-06"),
                vec![placed(1, 25, 2, 1)],
            )
        },
        Case {
            exact: Some(104578),
            ..case(
                "the id of another entry of the show",
                attack_on_titan(),
                3,
                two_parts(),
                vec![placed(1, 12, 99147, 1), placed(13, 22, 104578, 1)],
            )
        },
        Case {
            exact: Some(404),
            ..case(
                "an id AniList does not have",
                attack_on_titan(),
                1,
                weekly(1, 25, "2013-04-07"),
                vec![unplaced(1, 25, NoMatch)],
            )
        },
        case(
            "another title, however alike",
            vec![entry(
                1,
                "Attack on Titans",
                ("2013-04-07", "2013-09-29"),
                25,
            )],
            1,
            weekly(1, 25, "2013-04-07"),
            vec![unplaced(1, 25, NoMatch)],
        ),
        case(
            "episodes that aired in another order",
            vec![entry(1, TITLE, ("2020-01-05", "2020-01-19"), 3)],
            1,
            vec![
                episode(1, Some(anime::day("2020-01-05"))),
                episode(2, Some(anime::day("2020-01-19"))),
                episode(3, Some(anime::day("2020-01-12"))),
            ],
            vec![unplaced(1, 3, Numbering)],
        ),
        case(
            "a movie in between, which holds no episode",
            chain(vec![
                entry(1, TITLE, ("2020-01-05", "2020-03-22"), 12),
                of_format(
                    entry(
                        2,
                        "Attack on Titan: The Movie",
                        ("2020-02-01", "2020-02-01"),
                        1,
                    ),
                    MediaFormat::Movie,
                ),
                entry(3, "Attack on Titan II", ("2021-01-03", "2021-03-21"), 12),
            ]),
            2,
            weekly(1, 12, "2021-01-03"),
            vec![placed(1, 12, 3, 1)],
        ),
    ]
}

#[tokio::test]
async fn an_episode_is_placed_only_where_exactly_one_entry_fits() {
    for case in cases() {
        let providers = Providers::default();
        providers.add_entries(case.entries);
        // As TMDB writes it, and a name AniList does not have.
        let titles = ["ATTACK on  Titan!".to_owned(), "進撃の巨人".to_owned()];
        let found = entries(&providers, &titles, case.exact).await.unwrap();
        let parts = place(case.season, &case.episodes, &found, instant(NOW));
        assert_eq!(parts, case.want, "{}", case.name);
    }
}

#[tokio::test]
async fn a_chain_too_long_to_list_places_nothing() {
    let providers = Providers::default();
    let mut all = attack_on_titan();
    all.extend((1..=30).map(|n| entry(n, "Later", ("2022-01-01", "2022-03-01"), 9)));
    providers.add_entries(chain(all));
    let found = entries(&providers, &[TITLE.to_owned()], None)
        .await
        .unwrap();
    assert_eq!(found.unclear, Some(HeldReason::SeveralMatches));
}

#[tokio::test]
async fn a_provider_that_is_down_is_an_error_and_no_answer() {
    let providers = Providers::default();
    providers.add_entries(attack_on_titan());
    providers.down(Some(Provider::AniList));
    for exact in [None, Some(16498)] {
        let failed = entries(&providers, &[TITLE.to_owned()], exact).await;
        assert!(failed.is_err(), "{exact:?}");
    }
}

#[test]
fn a_part_turns_numbers_both_ways() {
    let part = placed(13, 22, 104578, 1);
    assert_eq!(part.entry_of(13), Some((104578, 1)));
    assert_eq!(part.entry_of(22), Some((104578, 10)));
    assert_eq!((part.entry_of(12), part.entry_of(23)), (None, None));
    assert_eq!(part.number_of(104578, 1), Some(13));
    assert_eq!(part.number_of(104578, 10), Some(22));
    assert_eq!(part.number_of(104578, 11), None);
    assert_eq!(part.number_of(104578, 0), None);
    assert_eq!(part.number_of(99147, 1), None);
    let none = unplaced(1, 2, HeldReason::NoMatch);
    assert_eq!((none.entry_of(1), none.number_of(1, 1)), (None, None));
    let json = serde_json::json!([
        { "first": 13, "last": 22, "entry": 104578, "number": 1 },
        { "first": 1, "last": 2, "reason": "no_match" },
    ]);
    let stored = serde_json::to_value([&part, &none]).unwrap();
    assert_eq!(stored, json);
    let read: Vec<Part> = serde_json::from_value(json).unwrap();
    assert_eq!(read, [part, none]);
}

#[test]
fn no_entries_place_nothing() {
    let none = Entries::default();
    let parts = place(1, &weekly(1, 2, "2020-01-05"), &none, instant(NOW));
    assert_eq!(parts, [unplaced(1, 2, HeldReason::NoMatch)]);
    assert!(place(1, &[], &none, instant(NOW)).is_empty());
}

/// The query itself, against a server that answers as AniList does.
#[tokio::test]
async fn the_entries_are_read_through_the_provider() {
    use stacks_core::media::{CameoProvider, MetadataProvider, ProviderSettings};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let query = body["query"].as_str().unwrap();
            assert!(query.contains("StacksAnimeEntries"));
            assert!(query.contains(&format!("perPage: {MAX_ENTRIES}")));
            assert_eq!(body["variables"]["ids"], serde_json::json!([99147, 5]));
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "Page": { "media": [{
                    "id": 99147, "format": "TV", "status": "FINISHED", "episodes": 12,
                    "title": { "romaji": null, "english": TITLE, "native": null },
                    "startDate": { "year": 2018, "month": 7, "day": 23 },
                    "endDate": { "year": 2018, "month": 10, "day": 15 },
                    "nextAiringEpisode": null,
                    "relations": { "edges": [
                        { "relationType": "PREQUEL", "node": { "id": 20958, "type": "ANIME" } },
                        { "relationType": "SEQUEL", "node": { "id": 104578, "type": "ANIME" } },
                    ] },
                }] } }
            }))
        })
        .mount(&server)
        .await;
    let settings = ProviderSettings {
        anilist_base_url: Some(server.uri()),
        ..ProviderSettings::default()
    };
    let provider = CameoProvider::new("key", &settings).unwrap();
    let found = provider.anime_entries(&[99147, 5]).await.unwrap();
    let want = AnimeEntry {
        neighbours: vec![20958, 104578],
        ..entry(99147, TITLE, ("2018-07-23", "2018-10-15"), 12)
    };
    assert_eq!(found, [want]);
}
