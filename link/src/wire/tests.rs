use jiff::Timestamp;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::client::PeerAddress;
use crate::key::SecretKey;
use crate::token::Token;

const ID: &str = "018f3a52-7c1e-7d55-8a35-5a1f5e0c9b11";

fn id() -> Uuid {
    ID.parse().unwrap()
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// Every JSON example of the document is read and written unchanged.
#[test]
fn the_documented_examples_are_what_the_crate_writes() {
    fn round_trip<T: Serialize + DeserializeOwned>(example: &Value) -> Value {
        serde_json::to_value(serde_json::from_value::<T>(example.clone()).unwrap()).unwrap()
    }

    let document = include_str!("../../../docs/peer-protocol.md");
    let mut examples = 0;
    for block in document.split("```json\n").skip(1) {
        let block = block.split("```").next().unwrap();
        for example in serde_json::Deserializer::from_str(block).into_iter::<Value>() {
            let example = example.unwrap();
            let written = if example.get("events").is_some() {
                round_trip::<LinkEventBatch>(&example)
            } else if example.get("kind").is_some() {
                round_trip::<LinkTitle>(&example)
            } else {
                round_trip::<crate::PublicKeyDocument>(&example)
            };
            assert_eq!(written, example);
            examples += 1;
        }
    }
    assert_eq!(examples, 5);
}

/// Each kind of event, read and written unchanged.
#[test]
fn each_event_keeps_its_form() {
    let movie = json!({
        "kind": "movie",
        "ids": { "tmdb": 550, "imdb": "tt0137523" },
    });
    let episode = json!({
        "kind": "episode",
        "show": { "tmdb": 1429, "tvdb": 267440, "anilist": 99147 },
        "season": 3,
        "number": 1,
        "air_date": "2018-07-23",
    });
    let events = [
        json!({ "id": ID, "at": "2027-01-01T20:00:00Z", "play": {
            "title": episode, "watched_at": "2027-01-01T20:00:00Z", "by_hand": true, "count": 3,
        }}),
        json!({ "id": ID, "at": "2027-01-01T20:00:00Z", "unwatched": { "title": movie } }),
        json!({ "id": ID, "at": "2027-01-01T20:00:00Z", "progress": {
            "title": movie, "position": { "position_ms": 90_000, "duration_ms": 8_340_000 },
        }}),
        json!({ "id": ID, "at": "2027-01-01T20:00:00Z", "progress": { "title": movie } }),
    ];
    for event in events {
        let read: LinkEvent = serde_json::from_value(event.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), event);
        let change = read.clone().into_change().unwrap();
        assert_eq!(LinkEvent::new(read.id, read.at, change), read);
    }
}

#[test]
fn null_reads_like_an_absent_member_and_is_never_written() {
    let cleared: LinkEvent = serde_json::from_value(json!({
        "id": ID,
        "at": "2027-01-01T20:00:00Z",
        "play": null,
        "progress": {
            "title": { "kind": "movie", "ids": { "tmdb": 550, "imdb": null } },
            "position": null,
        },
    }))
    .unwrap();
    let written = json!({
        "id": ID,
        "at": "2027-01-01T20:00:00Z",
        "progress": { "title": { "kind": "movie", "ids": { "tmdb": 550 } } },
    });
    assert_eq!(serde_json::to_value(cleared).unwrap(), written);

    let state = json!({ "index": 0, "plays": 0 });
    let read: WatchState = serde_json::from_value(state.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), state);
    let page = json!({ "items": [] });
    let read: LinkListPage = serde_json::from_value(page.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), page);
}

#[test]
fn unknown_fields_and_event_kinds_are_ignored() {
    let batch: LinkEventBatch = serde_json::from_value(json!({
        "link": ID,
        "priority": "high",
        "events": [
            { "id": ID, "at": "2027-01-01T20:00:00Z", "rating": { "score": 9 } },
            { "id": ID, "at": "2027-01-01T20:00:00Z", "mood": "good", "unwatched": {
                "title": { "kind": "movie", "ids": { "tmdb": 1, "letterboxd": "x" }, "cut": 2 },
            }},
            { "id": ID, "at": "2027-01-01T20:00:00Z",
              "unwatched": { "title": { "kind": "show", "ids": {} } },
              "progress": { "title": { "kind": "show", "ids": {} } } },
        ],
    }))
    .unwrap();
    let changes: Vec<_> = batch
        .events
        .into_iter()
        .map(LinkEvent::into_change)
        .collect();
    let title = LinkTitle::Movie {
        ids: LinkTitleIds {
            tmdb: Some(1),
            ..LinkTitleIds::default()
        },
    };
    let unwatched = LinkChange::Unwatched(LinkUnwatched { title });
    assert_eq!(changes, [None, Some(unwatched), None]);
}

#[test]
fn a_change_in_the_future_counts_as_its_arrival() {
    let title = LinkTitle::Movie {
        ids: LinkTitleIds::default(),
    };
    let change = LinkChange::Unwatched(LinkUnwatched { title });
    let made = at("2027-01-01T20:00:00Z");
    let event = LinkEvent::new(id(), made, change);
    let (before, after) = (at("2027-01-01T19:00:00Z"), at("2027-01-01T21:00:00Z"));
    assert_eq!(event.effective_at(after), made);
    assert_eq!(event.effective_at(before), before);
}

#[test]
fn the_browser_carries_secrets_only_in_the_fragment() {
    let stacks = PeerAddress::new("https://stacks.example:8443").unwrap();
    let beam = PeerAddress::new("https://beam.example").unwrap();
    let peer = SecretKey::generate().unwrap().0.fingerprint();
    let token = Token::generate().unwrap();
    let secret = token.expose();
    assert_eq!(
        pairing::approval_url(&stacks, &peer, &token).as_str(),
        format!("https://stacks.example:8443/connect/beam#peer={peer}&code={secret}")
    );
    assert_eq!(
        pairing::completion_url(&beam, &token).as_str(),
        format!("https://beam.example/connect/stacks#confirmation={secret}")
    );
    assert_eq!(
        pairing::cancellation_url(&beam).as_str(),
        "https://beam.example/connect/stacks#cancelled"
    );
}

#[test]
fn a_pairing_message_hides_its_secret() {
    let code = Token::generate().unwrap();
    let secret = code.expose();
    let lookup = LookUpPairing { code };
    assert!(!format!("{lookup:?}").contains(&secret));
}

/// Every type describes itself, under a name of its own.
#[cfg(feature = "schema")]
#[test]
fn every_wire_type_has_a_schema() {
    use kynos::schema::{Schema, registry::Registry};

    let mut registry = Registry::new();
    fn name_in<T: Schema>(registry: &mut Registry) -> String {
        registry.resolve::<T>();
        T::name().unwrap().as_str().to_owned()
    }
    macro_rules! name {
        ($type:ty) => {
            name_in::<$type>(&mut registry)
        };
    }
    let names = [
        name!(crate::PublicKeyDocument),
        name!(LinkEventBatch),
        name!(LinkEvent),
        name!(LinkPlay),
        name!(LinkUnwatched),
        name!(LinkProgress),
        name!(LinkPosition),
        name!(LinkTitle),
        name!(LinkTitleIds),
        name!(LinkAccount),
        name!(LookUpPairing),
        name!(PairingRequest),
        name!(RedeemPairing),
        name!(RedeemedPairing),
        name!(ConfirmPairing),
        name!(EndLink),
        name!(AvailabilityQuery),
        name!(AvailableTitles),
        name!(AvailableTitle),
        name!(AvailableEpisode),
        name!(WatchStateQuery),
        name!(WatchStates),
        name!(WatchState),
        name!(LinkListQuery),
        name!(LinkListKind),
        name!(LinkListPage),
        name!(LinkListItem),
    ];
    let distinct: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(distinct.len(), names.len());
}
