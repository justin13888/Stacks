//! Beam servers as peers: whose requests are accepted, and what an
//! administrator is told about each server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use api::admin::{AdminPeer, AdminPeers, PeerState};
use api::app::{App, Settings};
use jiff::SignedDuration;
use kynos::http::StatusCode;
use kynos::test::{TestClient, TestRequest, TestResponse};
use stacks_core::entity::enums::Role;
use stacks_core::entity::peer_nonce;
use stacks_core::peers::nonces::{self, NonceTable};
use stacks_link::verify::{CLOCK_SKEW_SECS, NonceStore as _};
use stacks_link::{PublicKeyDocument, SecretKey};
use support::peers::{Beam, SIGNATURE_REFUSED, trusting};
use support::{Credentials, Env};
use tokio_util::sync::CancellationToken;
use wiremock::ResponseTemplate;

use sea_orm::{EntityTrait, PaginatorTrait};

const KEY: &str = "/api/v1/peer/key";
const END: &str = "/api/v1/peer/links/end";
const ENDED: &str = r#"{"link":"01981a3c-7b1e-7d24-9d5f-0a4c6c1b2e3f"}"#;

fn end<'c>(client: &'c TestClient<App>) -> TestRequest<'c, App> {
    client.post(END).body("application/json", ENDED)
}

/// `ENDED` as `beam` signs it for this server, `ago` before now.
fn signed<'c>(
    env: &Env,
    client: &'c TestClient<App>,
    beam: &Beam,
    ago: SignedDuration,
) -> TestRequest<'c, App> {
    beam.sign(
        end(client),
        ("POST", END),
        ENDED.as_bytes(),
        &env.fingerprint(),
        ago,
    )
}

async fn send(env: &Env, client: &TestClient<App>, beam: &Beam) -> TestResponse {
    signed(env, client, beam, SignedDuration::ZERO).send().await
}

/// The response is the protocol's refusal, for a reason that says `why`.
fn assert_refused(response: &TestResponse, why: &str) {
    response.assert_problem(StatusCode::UNAUTHORIZED, SIGNATURE_REFUSED);
    let detail = response.json::<serde_json::Value>()["detail"].to_string();
    assert!(detail.contains(why), "{detail}");
}

async fn admin_view(env: &Env) -> AdminPeers {
    let root = env.user(Role::Admin).await;
    let client = env.client();
    let response = client
        .get("/api/v1/admin/peers")
        .session(&root)
        .send()
        .await;
    response.assert_status(StatusCode::OK);
    client.assert_conformance();
    assert!(!response.text().contains("stacks-link-sk1_"));
    response.json()
}

async fn only_peer(env: &Env) -> AdminPeer {
    let [peer] = <[AdminPeer; 1]>::try_from(admin_view(env).await.beam_servers).unwrap();
    peer
}

#[tokio::test]
async fn a_configured_peer_is_accepted_and_nobody_else() {
    let mut env = env!();
    // Without a link key there is nothing to publish, and nobody to call.
    let stranger = Beam::start("Stranger").await;
    let unlinked = env.client();
    unlinked.get(KEY).send().await.assert_problem(
        StatusCode::NOT_FOUND,
        &support::problem("link-not-configured"),
    );
    let own = SecretKey::generate().unwrap().0.fingerprint();
    let response = stranger
        .sign(
            end(&unlinked),
            ("POST", END),
            ENDED.as_bytes(),
            &own,
            SignedDuration::ZERO,
        )
        .send()
        .await;
    assert_refused(&response, "no link key");
    unlinked.assert_conformance();

    env.connect_beam().await;
    let client = env.client();
    let den = env.beam.as_ref().unwrap();
    let document: PublicKeyDocument = client.get(KEY).send().await.json();
    assert!(document.accept(&env.fingerprint()).is_ok());

    // The key is fetched when the first request needs it, and once.
    for _ in 0..2 {
        send(&env, &client, den)
            .await
            .assert_status(StatusCode::NO_CONTENT);
    }
    assert_eq!(den.server.received_requests().await.unwrap().len(), 1);

    assert_refused(
        &send(&env, &client, &stranger).await,
        "not configured as a peer",
    );
    // Signed for another server.
    let response = den
        .sign(
            end(&client),
            ("POST", END),
            ENDED.as_bytes(),
            &stranger.key.fingerprint(),
            SignedDuration::ZERO,
        )
        .send()
        .await;
    assert_refused(&response, "another server");
    // Signed for another body, by a clock that is far behind, and not at all.
    let response = env.sign(end(&client), "POST", END, b"{}").send().await;
    assert_refused(&response, "digest");
    let elsewhere = env.sign(end(&client), "POST", KEY, ENDED.as_bytes());
    assert_refused(&elsewhere.send().await, "does not match the request");
    let late = SignedDuration::from_mins(10);
    assert_refused(&signed(&env, &client, den, late).send().await, "expired");
    assert_refused(&end(&client).send().await, "missing");

    // Neither credential works where the other is expected.
    let root = env.user(Role::Admin).await;
    assert_refused(&end(&client).session(&root).send().await, "missing");
    env.sign(client.get("/api/v1/me"), "GET", "/api/v1/me", b"")
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    client.assert_conformance();

    // Only requests that were accepted spent a nonce.
    let spent = peer_nonce::Entity::find().count(&env.db.db).await.unwrap();
    assert_eq!(spent, 2);

    support::sweep::sweep(&env, "peers").await;
    env.assert_covered("peers");
}

#[tokio::test]
async fn a_replay_is_refused_across_a_restart() {
    let mut env = env!();
    let den = Beam::start("Den").await;
    let config = trusting(&[&den]);
    env.start_with(&config);

    let first = env.client();
    let headers = den
        .key
        .sign_request(
            stacks_link::RequestHead {
                method: &kynos::http::Method::POST,
                uri: &END.parse().unwrap(),
            },
            ENDED.as_bytes(),
            &env.fingerprint(),
            jiff::Timestamp::now(),
        )
        .unwrap();
    let same = |client| {
        headers.iter().fold(end(client), |request, (name, value)| {
            request.header(name.as_str(), value.to_str().unwrap())
        })
    };
    same(&first)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    assert_refused(&same(&first).send().await, "already received");

    env.start_with(&config);
    let restarted = env.client();
    assert_refused(&same(&restarted).send().await, "already received");
    send(&env, &restarted, &den)
        .await
        .assert_status(StatusCode::NO_CONTENT);
    restarted.assert_conformance();
}

#[tokio::test]
async fn a_nonce_is_forgotten_only_once_it_has_expired() {
    let env = env!();
    let peer = SecretKey::generate().unwrap().0.fingerprint();
    let table = NonceTable(&env.db.db);
    let now = jiff::Timestamp::now();
    let insert = async |nonce, until| table.insert(&peer, nonce, until).await.unwrap();
    assert!(insert("old", now - SignedDuration::from_secs(5)).await);
    assert!(insert("live", now + SignedDuration::from_secs(60)).await);
    // Another key's nonce is another nonce.
    let other = SecretKey::generate().unwrap().0.fingerprint();
    assert!(
        table
            .insert(&other, "live", now + SignedDuration::from_secs(60))
            .await
            .unwrap()
    );
    let forgotten = nonces::forget_expired(&env.db.db, chrono::Utc::now())
        .await
        .unwrap();
    assert_eq!(forgotten, 1);
    assert!(!insert("live", now + SignedDuration::from_secs(60)).await);
}

#[tokio::test]
async fn a_peer_with_another_key_is_refused_and_reported() {
    let mut env = env!();
    let den = Beam::start("Den").await;
    let (imposter, _) = SecretKey::generate().unwrap();
    den.publish(&imposter).await;
    env.start_with(&trusting(&[&den]));
    let client = env.client();

    // Its requests cannot be checked, so it is told to come back.
    let response = send(&env, &client, &den).await;
    response.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert!(!response.headers("retry-after").is_empty());
    // Asking again at once does not make this server ask the peer again.
    send(&env, &client, &den)
        .await
        .assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(den.server.received_requests().await.unwrap().len(), 1);

    let shown = only_peer(&env).await;
    assert_eq!(shown.state, PeerState::Down);
    assert_eq!(shown.last_contact_at, None);
    let error = shown.last_error.unwrap();
    assert!(error.contains("fingerprint"), "{error}");
    client.assert_conformance();

    // A server that signs with the key it shows is still not the one named.
    let den = Beam {
        key: imposter,
        ..den
    };
    assert_refused(&send(&env, &client, &den).await, "not configured as a peer");
}

#[tokio::test]
async fn a_caller_that_disconnects_does_not_reset_the_cooldown() {
    let mut env = env!();
    let den = Beam::silent("Den").await;
    den.answer(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .await;
    env.start_with(&trusting(&[&den]));
    let client = env.client();
    let asked = async || den.server.received_requests().await.unwrap().len();

    let reached = async {
        while asked().await == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        response = send(&env, &client, &den) => panic!("answered {}", response.status()),
        () = reached => {}
    }
    send(&env, &client, &den)
        .await
        .assert_status(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(asked().await, 1);
}

#[tokio::test]
async fn a_peer_that_is_down_is_told_apart_and_found_once_it_is_back() {
    let mut env = env!();
    let den = Beam::silent("Den").await;
    let config = trusting(&[&den]);
    env.start_with(&config);
    let shown = only_peer(&env).await;
    assert_eq!(shown.state, PeerState::Unchecked);
    assert_eq!(shown.address, "https://den.example.test");
    assert_eq!(shown.server_address, den.server.uri());
    assert_eq!(shown.fingerprint, den.key.fingerprint().to_string());

    let checked = async |answer| {
        den.answer(answer).await;
        env.peers.check_all(&env.db.db).await;
        only_peer(&env).await
    };
    let down = checked(ResponseTemplate::new(502)).await;
    assert_eq!(down.state, PeerState::Down);
    assert!(down.last_error.unwrap().contains("502"));
    let down = checked(ResponseTemplate::new(200).set_body_string("<html>")).await;
    assert!(down.last_error.unwrap().contains("not a link key"));
    let huge = "x".repeat(8 * 1024 * 1024);
    let down = checked(ResponseTemplate::new(200).set_body_string(huge)).await;
    assert!(down.last_error.unwrap().contains("not a link key"));
    // A redirect would leave the configured address.
    let elsewhere = ResponseTemplate::new(302).insert_header("location", KEY);
    let down = checked(elsewhere).await;
    assert!(down.last_error.unwrap().contains("302"));

    let ahead = chrono::Utc::now() + chrono::Duration::minutes(5);
    let key = ResponseTemplate::new(200)
        .set_body_json(den.key.public_key().document())
        .insert_header(
            "date",
            ahead.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        );
    let up = checked(key).await;
    assert_eq!(up.state, PeerState::Up);
    assert!(up.last_contact_at.is_some());
    let difference = up.clock_difference_seconds.unwrap();
    assert!((290..=300).contains(&difference), "{difference}");
    // The last failure is still told, with its time.
    assert!(up.last_error.is_some() && up.last_failed_at < up.checked_at);

    // What is known outlives a restart; another name is another server.
    env.start_with(&config);
    assert_eq!(only_peer(&env).await.state, PeerState::Up);
    let mut renamed = config.clone();
    renamed.beam_servers[0].name = "Attic".into();
    env.start_with(&renamed);
    assert_eq!(only_peer(&env).await.state, PeerState::Unchecked);

    // Removed, it is neither shown nor accepted.
    let removed = stacks_core::config::models::LinkConfig {
        beam_servers: Vec::new(),
        ..config
    };
    env.start_with(&removed);
    let view = admin_view(&env).await;
    assert_eq!(view.beam_servers, []);
    assert_eq!(view.fingerprint, Some(env.fingerprint().to_string()));
    assert_eq!(view.clock_tolerance_seconds, CLOCK_SKEW_SECS);
    assert_refused(
        &send(&env, &env.client(), &den).await,
        "not configured as a peer",
    );
}

#[tokio::test]
async fn an_accepted_request_is_a_contact() {
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();
    let den = env.beam.as_ref().unwrap();
    env.peers.check_all(&env.db.db).await;
    let backdate = "UPDATE peer_status SET last_contact_at = now() - interval '1 hour'";
    sea_orm::ConnectionTrait::execute_unprepared(&env.db.db, backdate)
        .await
        .unwrap();
    let before = only_peer(&env).await.last_contact_at.unwrap();
    send(&env, &client, den)
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let contact = only_peer(&env).await.last_contact_at.unwrap();
    assert!(contact > before);
    // Within the minute, the next one is not written down.
    send(&env, &client, den)
        .await
        .assert_status(StatusCode::NO_CONTENT);
    assert_eq!(only_peer(&env).await.last_contact_at, Some(contact));
}

#[tokio::test]
async fn an_unreachable_peer_is_said_to_be_so_and_watching_ends_on_request() {
    let mut env = env!();
    let den = Beam::silent("Den").await;
    let mut config = trusting(&[&den]);
    config.beam_servers[0].server_address = Some("http://127.0.0.1:9".into());
    env.start_with(&config);
    let expired = jiff::Timestamp::now() - SignedDuration::from_secs(5);
    let stranger = SecretKey::generate().unwrap().0.fingerprint();
    NonceTable(&env.db.db)
        .insert(&stranger, "old", expired)
        .await
        .unwrap();
    let stop = CancellationToken::new();
    let watching = env
        .peers
        .watch(&env.db.db, Duration::from_millis(10), stop.clone());
    let seen = async {
        // Each view takes several queries, so a few of them outlast a check.
        for _ in 0..200 {
            let peer = only_peer(&env).await;
            let nonces = peer_nonce::Entity::find().count(&env.db.db).await.unwrap();
            if peer.state == PeerState::Down && nonces == 0 {
                stop.cancel();
                return peer.last_error.unwrap();
            }
        }
        panic!("the peer was never checked, or its expired nonce never forgotten");
    };
    let ((), error) = tokio::join!(watching, seen);
    assert!(error.contains("could not be reached"), "{error}");
    assert!(!error.contains("127.0.0.1:9/"), "{error}");
}

#[tokio::test]
async fn peer_operations_are_limited_in_size_and_rate() {
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();
    // One byte past the limit, without a declared length to go by.
    let body = vec![b' '; usize::try_from(api::peers::MAX_BODY).unwrap() + 1];
    let stream = futures::stream::once({
        let body = bytes::Bytes::from(body.clone());
        async move { body }
    });
    let request = client.post(END).body_stream("application/json", stream);
    env.sign(request, "POST", END, &body)
        .send()
        .await
        .assert_status(StatusCode::PAYLOAD_TOO_LARGE);
    client.assert_conformance();

    // The peers' allowance is not the browsers', nor the other way around.
    let client = env.client_with(Settings {
        peer_rate_limit_per_minute: 1,
        ..support::settings()
    });
    let mut statuses = Vec::new();
    for _ in 0..3 {
        statuses.push(client.get(KEY).send().await.status());
    }
    assert!(statuses.contains(&StatusCode::TOO_MANY_REQUESTS));
    client
        .get("/api/v1/me")
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
}
