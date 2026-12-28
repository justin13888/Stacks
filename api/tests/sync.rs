//! Watch history shared with a Beam server, over the wire: what it delivers
//! and asks for, signed, and what it is sent. `core/tests/streaming.rs` has
//! what becomes of each event.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;

use api::library::{Play, PlaySource};
use jiff::{SignedDuration, Timestamp};
use kynos::http::StatusCode;
use kynos::test::{TestClient, TestResponse};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, EntityTrait};
use serde_json::{Value, json};
use stacks_core::entity::enums::{JobType, LinkState, Role};
use stacks_core::entity::{beam_link, beam_outbox, job};
use stacks_core::jobs::{JobContext, JobRunner};
use stacks_core::streaming::Sender;
use stacks_core::streaming::beam::Beam as BeamService;
use stacks_link::wire::{LinkChange, LinkEventBatch, LinkTitle, WatchStates, problems};
use support::peers::Beam;
use support::{Credentials, Env, TestUser};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use api::app::App;

const EVENTS: &str = "/api/v1/peer/events";
const STATES: &str = "/api/v1/peer/watch-states";
const MOVIE: &str = "tmdb:movie:550";

/// A Stacks server connected to one Beam server, with a linked user.
struct World {
    env: Env,
    ada: TestUser,
    link: Uuid,
}

async fn world() -> Option<World> {
    let mut env = Env::new().await?;
    env.connect_beam().await;
    let ada = env.user(Role::User).await;
    let link = beam_link::ActiveModel {
        id: Set(Uuid::now_v7()),
        user_id: Set(ada.id()),
        peer: Set("Den".into()),
        beam_account_id: Set("7".into()),
        beam_account_name: Set("ada".into()),
        ..Default::default()
    }
    .insert(&env.db.db)
    .await
    .unwrap();
    Some(World {
        env,
        ada,
        link: link.id,
    })
}

macro_rules! world {
    () => {
        match world().await {
            Some(world) => world,
            None => return,
        }
    };
}

impl World {
    fn beam(&self) -> &Beam {
        self.env.beam.as_ref().unwrap()
    }

    async fn signed(&self, client: &TestClient<App>, target: &str, body: &Value) -> TestResponse {
        let body = body.to_string();
        let request = client
            .post(target)
            .body("application/json", body.clone().into_bytes());
        self.env
            .sign(request, "POST", target, body.as_bytes())
            .send()
            .await
    }

    async fn deliver(&self, client: &TestClient<App>, events: Value) -> TestResponse {
        let batch = json!({ "link": self.link, "events": events });
        self.signed(client, EVENTS, &batch).await
    }

    /// What Ada's history says of plays, newest first.
    async fn history(&self, client: &TestClient<App>) -> Vec<(String, Play)> {
        let response = client
            .get("/api/v1/history")
            .session(&self.ada)
            .send()
            .await;
        response.assert_status(StatusCode::OK);
        let mut history = response.json::<Value>();
        let items = history["items"].as_array_mut().unwrap().iter_mut();
        let changes = items.map(|item| item["event"]["change"].take());
        changes
            .filter_map(|mut change| {
                let play = change.get_mut("play")?.take();
                let kind = change["kind"].as_str()?.to_owned();
                Some((kind, serde_json::from_value(play).unwrap()))
            })
            .collect()
    }

    /// Have Beam answer deliveries with `response`.
    async fn answers(&self, response: ResponseTemplate) {
        self.beam().server.reset().await;
        Mock::given(method("POST"))
            .and(path("/v1/peer/events"))
            .respond_with(response)
            .mount(&self.beam().server)
            .await;
    }

    async fn send(&self) -> usize {
        let db = &self.env.db.db;
        let service = Arc::new(BeamService::new(self.env.peers.clone()));
        db.execute_unprepared("UPDATE beam_link_sync SET next_attempt_at = now()")
            .await
            .unwrap();
        Sender::new(db.clone(), self.env.peers.clone(), service)
            .pass()
            .await
            .unwrap()
    }

    async fn state(&self) -> LinkState {
        let link = beam_link::Entity::find_by_id(self.link)
            .one(&self.env.db.db)
            .await;
        link.unwrap().unwrap().state
    }
}

fn fight_club() -> Value {
    json!({ "kind": "movie", "ids": { "tmdb": 550 } })
}

fn event(at: Timestamp, what: &str, body: Value) -> Value {
    json!({ "id": Uuid::now_v7(), "at": at, what: body })
}

fn ago(hours: i64) -> Timestamp {
    let at = Timestamp::now() - SignedDuration::from_hours(hours);
    Timestamp::from_second(at.as_second()).unwrap()
}

#[tokio::test]
async fn what_is_finished_in_beam_shows_in_stacks() {
    let w = world!();
    let client = w.env.client();
    let at = ago(5);
    let play = json!({ "title": fight_club(), "watched_at": at });
    let played = event(at, "play", play);
    let progress = event(
        ago(1),
        "progress",
        json!({ "title": { "kind": "movie", "ids": { "tmdb": 551 } },
                "position": { "position_ms": 1000 } }),
    );
    let unknown = event(ago(1), "rated", json!({ "stars": 5 }));
    for _ in 0..2 {
        w.deliver(&client, json!([played, progress, unknown]))
            .await
            .assert_status(StatusCode::NO_CONTENT);
    }
    let [(kind, play)] = &w.history(&client).await[..] else {
        panic!("one play")
    };
    assert_eq!(kind, "play_logged");
    assert_eq!((play.source, play.watched_at), (PlaySource::Beam, Some(at)));

    // Starting something adds nothing, but it can be resumed.
    let stopped = client.get("/api/v1/titles/tmdb:movie:551/resume-positions");
    let stopped = stopped.session(&w.ada).send().await.json::<Value>();
    assert_eq!(stopped["items"][0]["position_ms"], 1000);
    client
        .get("/api/v1/library/tmdb:movie:551")
        .session(&w.ada)
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let undone = event(ago(1), "unwatched", json!({ "title": fight_club() }));
    w.deliver(&client, json!([undone]))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let history = w.history(&client).await;
    let kinds: Vec<_> = history.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(kinds, ["play_voided", "play_logged"]);
    client.assert_conformance();
}

#[tokio::test]
async fn beam_reads_the_state_of_titles_that_are_new_to_it() {
    let w = world!();
    let client = w.env.client();
    let at = ago(5);
    let play = json!({ "title": fight_club(), "watched_at": at });
    w.deliver(&client, json!([event(at, "play", play)]))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let ids = json!({ "tmdb": 99_999 });
    let query = json!({ "link": w.link, "titles": [
        { "kind": "show", "ids": ids },
        { "kind": "movie", "ids": ids },
        fight_club(),
    ]});
    let response = w.signed(&client, STATES, &query).await;
    response.assert_status(StatusCode::OK);
    let [state] = &response.json::<WatchStates>().states[..] else {
        panic!("one state")
    };
    assert_eq!((state.index, state.plays), (2, 1));
    assert_eq!(
        (state.last_watched_at, state.changed_at),
        (Some(at), Some(at))
    );
    // What it stopped in has a position and no plays.
    let position = json!({ "position_ms": 1000, "duration_ms": 9000 });
    let progress = json!({ "title": fight_club(), "position": position });
    let later = ago(1);
    w.deliver(&client, json!([event(later, "progress", progress)]))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let response = w.signed(&client, STATES, &query).await;
    let states = response.json::<Value>();
    assert_eq!(states["states"][0]["position"], position);
    assert_eq!(states["states"][0]["position_changed_at"], json!(later));
    client.assert_conformance();
}

#[tokio::test]
async fn what_is_logged_in_stacks_is_delivered_to_beam_once_it_is_back() {
    let w = world!();
    let client = w.env.client();
    let at = ago(3);
    client
        .post(&format!("/api/v1/library/{MOVIE}/plays"))
        .session(&w.ada)
        .json(&json!({ "kind": "movie", "watched_at": at }))
        .send()
        .await
        .assert_status(StatusCode::CREATED);
    w.answers(ResponseTemplate::new(503)).await;
    assert_eq!(w.send().await, 0);
    w.answers(ResponseTemplate::new(204)).await;
    assert_eq!(w.send().await, 1);
    let requests = w.beam().server.received_requests().await.unwrap();
    let [request] = &requests[..] else {
        panic!("one request")
    };
    let batch: LinkEventBatch = request.body_json().unwrap();
    assert_eq!(batch.link, w.link);
    let [sent] = &batch.events[..] else {
        panic!("one event")
    };
    let Some(LinkChange::Play(play)) = sent.clone().into_change() else {
        panic!("a play")
    };
    assert_eq!((play.watched_at, play.by_hand), (Some(at), true));
    let LinkTitle::Movie { ids } = play.title else {
        panic!("a movie")
    };
    assert_eq!(ids.tmdb, Some(550));

    // The first pass also queued the link's merge, which Beam ignores as it
    // has the title. The job runner carries it out.
    let jobs = job::Entity::find().all(&w.env.db.db).await.unwrap();
    assert!(jobs.iter().any(|j| j.job_type == JobType::LinkMerge));
    let ctx = JobContext::new(w.env.db.db.clone(), Arc::new(w.env.metadata.clone()));
    JobRunner::new(ctx).run_once().await.unwrap();
    let queued = beam_outbox::Entity::find().all(&w.env.db.db).await.unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].play_count, Some(1));

    // Beam ended the link: so does Stacks.
    let ended = json!({ "type": format!("{}{}", problems::BASE, problems::LINK_ENDED) });
    w.answers(ResponseTemplate::new(410).set_body_json(ended))
        .await;
    w.send().await;
    assert_eq!(w.state().await, LinkState::Ended);
}

#[tokio::test]
async fn the_operations_answer_what_they_declare() {
    let w = world!();
    support::sweep::sweep(&w.env, "sync").await;
    let client = w.env.client();
    let at = ago(1);
    let valid = event(at, "play", json!({ "title": fight_club() }));

    // Nothing, and more than a batch.
    let many: Vec<_> = (0..101).map(|_| valid.clone()).collect();
    for events in [json!([]), json!(many)] {
        w.deliver(&client, events)
            .await
            .assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let batch = json!({ "link": w.link, "events": [valid] });
    let query = json!({ "link": w.link, "titles": [fight_club()] });
    let calls = [(EVENTS, &batch), (STATES, &query)];
    let everywhere = async |status, problem: Option<&str>| {
        for (target, body) in calls {
            let response = w.signed(&client, target, body).await;
            response.assert_status(status);
            if let Some(slug) = problem {
                let kind = response.json::<Value>()["type"].clone();
                assert_eq!(kind, format!("{}{slug}", problems::BASE));
            }
        }
    };
    let sql = async |sql: &str| w.env.db.db.execute_unprepared(sql).await.unwrap();

    // The account is disabled, and then is not.
    w.env.deactivate(&w.ada).await;
    everywhere(StatusCode::FORBIDDEN, Some(problems::LINK_SUSPENDED)).await;
    sql("UPDATE users SET deactivated_at = NULL").await;

    // Another server's link is no link of this one's.
    sql("UPDATE beam_links SET peer = 'Attic'").await;
    everywhere(StatusCode::GONE, Some(problems::LINK_ENDED)).await;
    sql("UPDATE beam_links SET peer = 'Den'").await;
    assert!(w.plays_of_nobody().await);

    sql("ALTER TABLE media_refs RENAME TO gone").await;
    everywhere(StatusCode::INTERNAL_SERVER_ERROR, None).await;
    sql("ALTER TABLE gone RENAME TO media_refs").await;
    everywhere_ok(&w, &client, &batch, &query).await;
    client.assert_conformance();
    w.env.assert_covered("sync");
}

/// After every refusal, the same requests succeed.
async fn everywhere_ok(w: &World, client: &TestClient<App>, batch: &Value, query: &Value) {
    let delivered = w.signed(client, EVENTS, batch).await;
    delivered.assert_status(StatusCode::NO_CONTENT);
    let states = w.signed(client, STATES, query).await;
    states.assert_status(StatusCode::OK);
    assert_eq!(states.json::<WatchStates>().states.len(), 1);
}

impl World {
    /// Whether no refused delivery left a play behind.
    async fn plays_of_nobody(&self) -> bool {
        let plays = stacks_core::entity::play::Entity::find();
        plays.one(&self.env.db.db).await.unwrap().is_none()
    }
}
