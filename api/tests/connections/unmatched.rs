//! What came over a link and matched no title exactly: listing it, saying
//! what it is, and leaving it out.

use api::connections::{BeamTitleIds, UnmatchedReason, UnmatchedTitle};
use jiff::Timestamp;
use serde_json::Value;
use support::metadata::ONE_PIECE;

use super::*;

const EVENTS: &str = "/api/v1/peer/events";
const UNMATCHED: &str = "/api/v1/connections/unmatched";

/// Episode `number` of a show only TVDB's id is known of.
fn episode(number: u32) -> Value {
    json!({ "kind": "episode", "show": { "tvdb": 81797 }, "season": 21, "number": number })
}

fn movie() -> Value {
    json!({ "kind": "movie", "ids": { "imdb": "tt0000009" } })
}

impl World {
    /// Have Den say that `titles` were watched, an hour apart.
    async fn watched(&self, client: &TestClient<App>, link: Uuid, titles: &[Value]) {
        let now = Timestamp::now();
        let events: Vec<Value> = titles
            .iter()
            .zip(1..)
            .map(|(title, hours)| {
                let at = now - SignedDuration::from_hours(hours);
                let play = json!({ "title": title, "watched_at": at });
                json!({ "id": Uuid::now_v7(), "at": at, "play": play })
            })
            .collect();
        let batch = json!({ "link": link, "events": events });
        let response = self.signed(client, &self.den, EVENTS, &batch).await;
        response.assert_status(StatusCode::NO_CONTENT);
    }

    async fn unmatched(&self, client: &TestClient<App>, user: &TestUser) -> Vec<UnmatchedTitle> {
        let response = client.get(UNMATCHED).session(user).send().await;
        response.assert_status(StatusCode::OK);
        response.json::<Page<UnmatchedTitle>>().items
    }

    async fn choose(
        &self,
        client: &TestClient<App>,
        user: &TestUser,
        id: Uuid,
        choice: Value,
    ) -> TestResponse {
        client
            .post(&format!("{UNMATCHED}/{id}/match"))
            .session(user)
            .json(&choice)
            .send()
            .await
    }

    async fn dismiss(&self, client: &TestClient<App>, user: &TestUser, id: Uuid) -> TestResponse {
        client
            .delete(&format!("{UNMATCHED}/{id}"))
            .session(user)
            .send()
            .await
    }

    /// Every response of the three operations that is theirs alone.
    pub async fn every_unmatched_response(
        &self,
        client: &TestClient<App>,
        user: &TestUser,
        link: Uuid,
    ) {
        self.watched(client, link, &[episode(1), movie()]).await;
        let all = self.unmatched(client, user).await;
        let show = all.iter().find(|u| u.season.is_some()).unwrap().id;
        let movie = all.iter().find(|u| u.season.is_none()).unwrap().id;
        self.env.metadata.set_missing("tmdb:movie:404");
        for (choice, status, slug) in [
            (
                json!({ "ref": "tmdb:movie:404" }),
                StatusCode::NOT_FOUND,
                "title-not-found",
            ),
            (
                json!({ "ref": "tmdb:movie:550" }),
                StatusCode::UNPROCESSABLE_ENTITY,
                "wrong-title-kind",
            ),
            (
                json!({ "ref": ONE_PIECE, "episode": 7 }),
                StatusCode::NOT_FOUND,
                "episode-not-found",
            ),
        ] {
            let response = self.choose(client, user, show, choice).await;
            response.assert_problem(status, &problem(slug));
        }
        let choice = json!({ "ref": ONE_PIECE });
        let response = self.choose(client, user, show, choice.clone()).await;
        response.assert_status(StatusCode::NO_CONTENT);
        let response = self.choose(client, user, show, choice).await;
        response.assert_problem(StatusCode::NOT_FOUND, &problem("unmatched-not-found"));
        let response = self.dismiss(client, user, movie).await;
        response.assert_status(StatusCode::NO_CONTENT);
        let response = self.dismiss(client, user, movie).await;
        response.assert_problem(StatusCode::NOT_FOUND, &problem("unmatched-not-found"));
    }
}

#[tokio::test]
async fn an_unmatched_season_is_listed_until_its_user_says_what_it_is() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let eve = w.env.user(Role::User).await;
    let link = w.link(&client, &ada, "ada").await;
    w.watched(&client, link, &[episode(3), episode(2)]).await;

    let [found] = &w.unmatched(&client, &ada).await[..] else {
        panic!("one season")
    };
    let ids = BeamTitleIds {
        tmdb: None,
        anilist: None,
        imdb: None,
        tvdb: Some(81797),
    };
    assert_eq!((&found.name, &found.ids), (&None, &ids));
    assert_eq!((found.season, &found.episodes[..]), (Some(21), &[2, 3][..]));
    assert_eq!(found.servers, ["Den"]);
    assert_eq!(found.reason, UnmatchedReason::NoMatch);

    // It is nobody else's to see or to decide.
    assert!(w.unmatched(&client, &eve).await.is_empty());
    let choice = json!({ "ref": ONE_PIECE, "season": 1, "episode": 4 });
    for response in [
        w.choose(&client, &eve, found.id, choice.clone()).await,
        w.dismiss(&client, &eve, found.id).await,
    ] {
        response.assert_problem(StatusCode::NOT_FOUND, &problem("unmatched-not-found"));
    }

    let response = w.choose(&client, &ada, found.id, choice).await;
    response.assert_status(StatusCode::NO_CONTENT);
    assert!(w.unmatched(&client, &ada).await.is_empty());
    // The next one of the season follows.
    w.watched(&client, link, &[episode(4)]).await;
    let response = client.get("/api/v1/history").session(&ada).send().await;
    response.assert_status(StatusCode::OK);
    let history = response.json::<Value>();
    let mut numbers: Vec<_> = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["event"]["change"]["play"]["episode"].as_i64())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [4, 5, 6], "{history}");
    client.assert_conformance();
}
