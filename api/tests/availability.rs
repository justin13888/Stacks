//! What a linked user can play on Beam, over the wire: what Stacks asks each
//! server, and what it makes of the answer. `core/tests/streaming` has the
//! pace of it, and AniList titles.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::HashMap;
use std::time::Duration;

use api::app::App;
use api::availability::{AvailabilityAnswer, PlayableEpisode};
use kynos::http::StatusCode;
use kynos::test::{TestClient, TestResponse};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};
use serde_json::{Value, json};
use stacks_core::entity::beam_link;
use stacks_core::entity::enums::{LinkState, Role};
use stacks_core::streaming::availability::Pace;
use stacks_link::wire::{AvailabilityQuery, LinkTitle, problems};
use support::peers::{Beam, trusting};
use support::{Credentials, Env, TestUser};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, Request, ResponseTemplate};

const AVAILABILITY: &str = "/api/v1/availability";
const DUNE: &str = "tmdb:movie:438631";
const HEAT: &str = "tmdb:movie:949";
const SHOW: &str = "tmdb:show:1396";

/// A Stacks server connected to two Beam servers, Den and Attic.
struct World {
    env: Env,
    den: Beam,
    attic: Beam,
}

async fn world() -> Option<World> {
    let mut env = Env::new().await?;
    let (den, attic) = (Beam::start("Den").await, Beam::start("Attic").await);
    env.start_with(&trusting(&[&den, &attic]));
    Some(World { env, den, attic })
}

macro_rules! world {
    () => {
        match world().await {
            Some(world) => world,
            None => return,
        }
    };
}

/// What one account may play, by TMDB id: the title's page, and its episodes.
type Shelf = HashMap<u64, (String, Value)>;

fn shelf(titles: &[(u64, &str)]) -> Shelf {
    let entry = |(id, url): &(u64, &str)| (*id, ((*url).to_owned(), json!([])));
    titles.iter().map(entry).collect()
}

/// Have `beam` answer each link with its shelf, and any other as ended.
async fn shelve(beam: &Beam, shelves: Vec<(Uuid, Shelf)>) {
    let shelves: HashMap<Uuid, Shelf> = shelves.into_iter().collect();
    let answer = move |request: &Request| {
        let query: AvailabilityQuery = request.body_json().expect("a query");
        let Some(shelf) = shelves.get(&query.link) else {
            return ended();
        };
        let found = query.titles.iter().enumerate().filter_map(|(index, t)| {
            let (LinkTitle::Movie { ids } | LinkTitle::Show { ids }) = t else {
                panic!("Stacks asked for an episode");
            };
            let (url, episodes) = shelf.get(&ids.tmdb?)?;
            let episodes = if query.episodes { episodes } else { &json!([]) };
            Some(json!({ "index": index, "url": url, "episodes": episodes }))
        });
        let found: Vec<Value> = found.collect();
        ResponseTemplate::new(200).set_body_json(json!({ "titles": found }))
    };
    beam.server.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/peer/availability"))
        .respond_with(answer)
        .mount(&beam.server)
        .await;
}

fn ended() -> ResponseTemplate {
    ResponseTemplate::new(410).set_body_json(json!({
        "type": format!("{}{}", problems::BASE, problems::LINK_ENDED),
        "status": 410,
    }))
}

/// Have `beam` answer everyone with `response`.
async fn answers(beam: &Beam, response: ResponseTemplate) {
    beam.server.reset().await;
    Mock::given(method("POST"))
        .respond_with(response)
        .mount(&beam.server)
        .await;
}

impl World {
    async fn link(&self, user: &TestUser, beam: &Beam) -> Uuid {
        let link = beam_link::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user.id()),
            peer: Set(beam.name.clone()),
            beam_account_id: Set(user.id().to_string()),
            beam_account_name: Set("someone".into()),
            ..Default::default()
        };
        link.insert(&self.env.db.db).await.unwrap().id
    }
}

async fn ask(client: &TestClient<App>, user: &TestUser, body: Value) -> TestResponse {
    client
        .post(AVAILABILITY)
        .session(user)
        .json(&body)
        .send()
        .await
}

async fn answer(client: &TestClient<App>, user: &TestUser, body: Value) -> AvailabilityAnswer {
    let response = ask(client, user, body).await;
    response.assert_status(StatusCode::OK);
    response.json()
}

/// Each title with its links, as `server url`.
fn links(answer: &AvailabilityAnswer) -> Vec<(String, Vec<String>)> {
    let titles = answer.titles.iter().map(|title| {
        let servers = title.servers.iter();
        let links = servers.map(|on| format!("{} {}", on.server, on.url));
        (title.reference.to_string(), links.collect())
    });
    titles.collect()
}

#[tokio::test]
async fn two_users_of_one_server_each_see_their_own() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let eve = w.env.user(Role::User).await;
    let nobody = w.env.user(Role::User).await;
    let (hers, his) = (w.link(&ada, &w.den).await, w.link(&eve, &w.den).await);
    let (dune, heat) = ("https://den.example.test/d", "https://den.example.test/h");
    let shelves = vec![
        (hers, shelf(&[(438_631, dune), (949, heat)])),
        (his, shelf(&[(949, heat)])),
    ];
    shelve(&w.den, shelves).await;

    let both = json!({ "titles": [DUNE, HEAT, SHOW] });
    // The second time comes from memory, and is no less each user's own.
    for _ in 0..2 {
        let answer = answer(&client, &ada, both.clone()).await;
        let expected = [
            (DUNE.to_owned(), vec![format!("Den {dune}")]),
            (HEAT.to_owned(), vec![format!("Den {heat}")]),
        ];
        assert_eq!(links(&answer), expected);
        let answer = self::answer(&client, &eve, both.clone()).await;
        assert_eq!(links(&answer), expected[1..]);
    }
    assert!(answer(&client, &nobody, both).await.titles.is_empty());
    let asked = w.den.server.received_requests().await.unwrap();
    assert_eq!(asked.len(), 2);
    client.assert_conformance();
}

#[tokio::test]
async fn several_servers_link_only_to_themselves() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let (den, attic) = (w.link(&ada, &w.den).await, w.link(&ada, &w.attic).await);
    let episodes = json!([
        { "season": 1, "number": 1, "url": "https://den.example.test/e/1" },
        { "season": 1, "number": 2, "url": "https://evil.example.test/e/2" },
        { "season": 1, "number": 3, "url": "javascript:alert(1)" },
    ]);
    let mut on_den = shelf(&[
        (438_631, "https://den.example.test/d"),
        // The address Stacks calls is not the one users open.
        (949, &format!("{}/h", w.den.server.uri())),
    ]);
    on_den.insert(1396, ("https://den.example.test/s".into(), episodes));
    let on_attic = shelf(&[
        (438_631, "https://attic.example.test/d"),
        (949, "https://den.example.test/h"),
        (1396, "https://user@attic.example.test/s"),
    ]);
    shelve(&w.den, vec![(den, on_den)]).await;
    shelve(&w.attic, vec![(attic, on_attic)]).await;

    let body = json!({ "titles": [DUNE, HEAT, SHOW], "episodes": true });
    let answer = answer(&client, &ada, body).await;
    let of = |server: &str, path: &str| {
        let host = server.to_lowercase();
        format!("{server} https://{host}.example.test/{path}")
    };
    assert_eq!(
        links(&answer),
        [
            (DUNE.to_owned(), vec![of("Den", "d"), of("Attic", "d")]),
            (SHOW.to_owned(), vec![of("Den", "s")]),
        ]
    );
    assert_eq!(
        answer.titles[1].servers[0].episodes,
        [PlayableEpisode {
            season: 1,
            episode: 1,
            url: "https://den.example.test/e/1".into(),
        }]
    );
    assert!(answer.unanswered.is_empty());
    client.assert_conformance();
}

#[tokio::test]
async fn a_server_that_is_slow_or_down_is_named_and_holds_up_nothing() {
    let mut w = world!();
    w.env.pace = Pace {
        patience: Duration::from_millis(500),
        ..Pace::default()
    };
    let ada = w.env.user(Role::User).await;
    let den = w.link(&ada, &w.den).await;
    w.link(&ada, &w.attic).await;
    let dune = shelf(&[(438_631, "https://den.example.test/d")]);
    shelve(&w.den, vec![(den, dune)]).await;
    let slow = ResponseTemplate::new(200)
        .set_delay(Duration::from_secs(60))
        .set_body_json(json!({ "titles": [] }));
    for failure in [
        slow,
        ResponseTemplate::new(503),
        ResponseTemplate::new(422),
        ResponseTemplate::new(200).set_body_string("<html>"),
    ] {
        answers(&w.attic, failure).await;
        // Another server, which remembers nothing.
        let client = w.env.client();
        let answer = answer(&client, &ada, json!({ "titles": [DUNE] })).await;
        let expected = "Den https://den.example.test/d".to_owned();
        assert_eq!(links(&answer), [(DUNE.to_owned(), vec![expected])]);
        assert_eq!(answer.unanswered, ["Attic"]);
        client.assert_conformance();
    }
    // A Beam from before the operation has nothing to say, and is not down.
    answers(&w.attic, ResponseTemplate::new(404)).await;
    let answer = answer(&w.env.client(), &ada, json!({ "titles": [HEAT] })).await;
    assert_eq!((answer.titles.len(), answer.unanswered.len()), (0, 0));
}

#[tokio::test]
async fn an_ended_link_has_nothing_to_play() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let (den, attic) = (w.link(&ada, &w.den).await, w.link(&ada, &w.attic).await);
    let dune = shelf(&[(438_631, "https://den.example.test/d")]);
    shelve(&w.den, vec![(den, dune)]).await;
    // Attic ended its side, and Stacks learns of it now.
    shelve(&w.attic, vec![]).await;
    let titles = json!({ "titles": [DUNE] });
    let before = answer(&client, &ada, titles.clone()).await;
    assert_eq!((before.titles.len(), before.unanswered.len()), (1, 0));
    let link = beam_link::Entity::find_by_id(attic).one(&w.env.db.db).await;
    assert_eq!(link.unwrap().unwrap().state, LinkState::Ended);

    // Ended here: what Den said is not repeated.
    client
        .delete(&format!("/api/v1/connections/{den}"))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let after = answer(&client, &ada, titles).await;
    assert_eq!((after.titles.len(), after.unanswered.len()), (0, 0));
    client.assert_conformance();
}

#[tokio::test]
async fn every_declared_response_is_exercised() {
    let mut w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let many: Vec<String> = (1..=101).map(|id| format!("tmdb:movie:{id}")).collect();
    answer(&client, &ada, json!({ "titles": many[..100] })).await;
    for titles in [json!(many), json!([]), json!(["tmdb:550"])] {
        let response = ask(&client, &ada, json!({ "titles": titles })).await;
        response.assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    }
    client.assert_conformance();
    w.env.beam = Some(Beam::start("Shed").await);
    support::sweep::sweep(&w.env, "availability").await;
    w.env.assert_covered("availability");
}
