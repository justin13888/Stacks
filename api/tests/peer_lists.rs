//! The lists a Beam server reads, over the wire. `core/tests/streaming/lists.rs`
//! has the order, and the ids of AniList entries.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use api::app::App;
use kynos::http::StatusCode;
use kynos::test::{TestClient, TestResponse};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait};
use serde_json::{Value, json};
use stacks_core::entity::beam_link;
use stacks_core::entity::enums::Role;
use stacks_link::wire::{LinkListPage, problems};
use support::metadata::{BREAKING_BAD, FIGHT_CLUB, ONE_PIECE, REPLY_1988};
use support::peers::{Beam, SIGNATURE_REFUSED, trusting};
use support::{Credentials, Env, TestUser};
use uuid::Uuid;

const LIST: &str = "/api/v1/peer/list";

async fn link(env: &Env, user: &TestUser, peer: &str) -> Uuid {
    let id = Uuid::now_v7();
    beam_link::ActiveModel {
        id: Set(id),
        user_id: Set(user.id()),
        peer: Set(peer.into()),
        beam_account_id: Set(user.id().to_string()),
        beam_account_name: Set("ada".into()),
        ..Default::default()
    }
    .insert(&env.db.db)
    .await
    .unwrap();
    id
}

/// What Den is answered when it asks for `query`.
async fn read(env: &Env, client: &TestClient<App>, query: &str) -> TestResponse {
    let target = format!("{LIST}?{query}");
    env.sign(client.get(&target), "GET", &target, b"")
        .send()
        .await
}

async fn page(env: &Env, client: &TestClient<App>, query: &str) -> LinkListPage {
    let response = read(env, client, query).await;
    response.assert_status(StatusCode::OK);
    response.json()
}

async fn add(client: &TestClient<App>, user: &TestUser, title: &str, entry: Value) {
    client
        .put(&format!("/api/v1/library/{title}"))
        .session(user)
        .json(&entry)
        .send()
        .await
        .assert_status(StatusCode::CREATED);
}

/// The titles of a page, by the addresses of their pages.
fn titles(page: &LinkListPage) -> Vec<&str> {
    let urls = page.items.iter().map(|item| item.url.as_str());
    urls.map(|url| url.strip_prefix("http://localhost:3000/titles/").unwrap())
        .collect()
}

#[tokio::test]
async fn a_linked_users_lists_are_read_page_by_page() {
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();
    let ada = env.user(Role::User).await;
    let link = link(&env, &ada, "Den").await;
    let private = json!({ "status": "planning", "score": 80, "favourite": true, "notes": "hush" });
    add(&client, &ada, FIGHT_CLUB, private).await;
    for title in [BREAKING_BAD, REPLY_1988, ONE_PIECE] {
        add(&client, &ada, title, json!({ "status": "planning" })).await;
    }
    // Somebody else's list is somebody else's.
    let bob = env.user(Role::User).await;
    let favourite = json!({ "status": "completed", "favourite": true });
    add(&client, &bob, BREAKING_BAD, favourite).await;

    let planned = format!("link={link}&list=planned");
    let all = page(&env, &client, &planned).await;
    assert_eq!(
        titles(&all),
        [ONE_PIECE, REPLY_1988, BREAKING_BAD, FIGHT_CLUB]
    );
    assert_eq!(all.next_cursor, None);

    let first = page(&env, &client, &format!("{planned}&limit=3")).await;
    assert_eq!(titles(&first), titles(&all)[..3]);
    let cursor = first.next_cursor.unwrap();
    let last = page(&env, &client, &format!("{planned}&limit=3&cursor={cursor}")).await;
    assert_eq!(titles(&last), [FIGHT_CLUB]);
    assert_eq!(last.next_cursor, None);

    // An item is what the protocol says, to the last member.
    let refs = "INSERT INTO media_refs (media_id, provider, kind, external_id, is_primary) \
                SELECT media_id, 'imdb', kind, 'tt0137523', false \
                FROM media_refs WHERE external_id = '550'";
    env.db.db.execute_unprepared(refs).await.unwrap();
    env.db
        .db
        .execute_unprepared("UPDATE media SET start_date = '1999-10-15' WHERE kind = 'movie'")
        .await
        .unwrap();
    let favourites = format!("link={link}&list=favourites");
    let response = read(&env, &client, &favourites).await;
    assert_eq!(
        response.json::<Value>(),
        json!({ "items": [{
            "title": { "kind": "movie", "ids": { "tmdb": 550, "imdb": "tt0137523" } },
            "name": "Fight Club",
            "year": 1999,
            "url": "http://localhost:3000/titles/tmdb:movie:550",
        }]})
    );

    // A cursor continues the list it came from, and no other.
    for wrong in [cursor.as_str(), "eA"] {
        read(&env, &client, &format!("{favourites}&cursor={wrong}"))
            .await
            .assert_problem(StatusCode::BAD_REQUEST, &support::problem("invalid-cursor"));
    }

    // Neither what is deleted nor what is blocked.
    client
        .delete(&format!("/api/v1/library/{REPLY_1988}"))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    client
        .put(&format!("/api/v1/blocklist/{ONE_PIECE}"))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let left = page(&env, &client, &planned).await;
    assert_eq!(titles(&left), [BREAKING_BAD, FIGHT_CLUB]);
    client.assert_conformance();
}

#[tokio::test]
async fn a_list_is_read_only_over_a_link_of_the_caller() {
    let mut env = env!();
    let (den, attic) = (Beam::start("Den").await, Beam::start("Attic").await);
    env.start_with(&trusting(&[&den, &attic]));
    env.beam = Some(den);
    support::sweep::sweep(&env, "peer-lists").await;
    let client = env.client();
    let ada = env.user(Role::User).await;
    let bob = env.user(Role::User).await;
    let own = link(&env, &ada, "Den").await;
    let of_attic = link(&env, &bob, "Attic").await;
    let query = |link: Uuid| format!("link={link}&list=planned");
    let refused = async |link, status, slug| {
        read(&env, &client, &query(link))
            .await
            .assert_problem(status, &format!("{}{slug}", problems::BASE));
    };
    page(&env, &client, &query(own)).await;

    // Attic's user, and nobody's, are the same to Den.
    for other in [of_attic, Uuid::now_v7()] {
        refused(other, StatusCode::GONE, problems::LINK_ENDED).await;
    }

    env.deactivate(&ada).await;
    refused(own, StatusCode::FORBIDDEN, problems::LINK_SUSPENDED).await;
    let sql = async |sql: &str| env.db.db.execute_unprepared(sql).await.unwrap();
    sql("UPDATE users SET deactivated_at = NULL").await;

    sql("ALTER TABLE library_entries RENAME TO gone").await;
    read(&env, &client, &query(own))
        .await
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    sql("ALTER TABLE gone RENAME TO library_entries").await;
    page(&env, &client, &query(own)).await;

    // Its user ends it.
    client
        .delete(&format!("/api/v1/connections/{own}"))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    refused(own, StatusCode::GONE, problems::LINK_ENDED).await;
    client.assert_conformance();
    env.assert_covered("peer-lists");
}

#[tokio::test]
async fn a_request_for_a_list_is_taken_once_as_it_was_signed() {
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();
    let ada = env.user(Role::User).await;
    let link = link(&env, &ada, "Den").await;
    let planned = format!("{LIST}?link={link}&list=planned");
    let favourites = format!("{LIST}?link={link}&list=favourites");
    let refused = |response: &TestResponse, why: &str| {
        response.assert_problem(StatusCode::UNAUTHORIZED, SIGNATURE_REFUSED);
        let detail = response.json::<Value>()["detail"].to_string();
        assert!(detail.contains(why), "{detail}");
    };

    // Signed for the other list.
    let response = env
        .sign(client.get(&favourites), "GET", &planned, b"")
        .send()
        .await;
    refused(&response, "does not match the request");
    // With a body, signed or not.
    for signed in [&b""[..], b"{}"] {
        let request = client.get(&planned).body("application/json", "{}");
        let response = env.sign(request, "GET", &planned, signed).send().await;
        refused(&response, "takes none");
    }
    // A digest of something that did not come.
    let response = env
        .sign(client.get(&planned), "GET", &planned, b"{}")
        .send()
        .await;
    refused(&response, "digest");

    let beam = env.beam.as_ref().unwrap();
    let head = stacks_link::RequestHead {
        method: &kynos::http::Method::GET,
        uri: &planned.parse().unwrap(),
    };
    let now = jiff::Timestamp::now();
    let headers = beam.key.sign_request(head, b"", &env.fingerprint(), now);
    let headers = headers.unwrap();
    let same = async || {
        let request = headers
            .iter()
            .fold(client.get(&planned), |request, (name, value)| {
                request.header(name.as_str(), value.to_str().unwrap())
            });
        request.send().await
    };
    same().await.assert_status(StatusCode::OK);
    refused(&same().await, "already received");
}
