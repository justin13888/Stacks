//! Linking a Stacks account to a Beam account, from the code Beam's browser
//! session began with to the end of the link, against a fake Beam server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;

use api::app::App;
use api::connections::{ApprovedPairing, Connection, ConnectionState, PairingOffer};
use api::page::Page;
use jiff::SignedDuration;
use kynos::http::StatusCode;
use kynos::test::{TestClient, TestResponse};
use sea_orm::{ConnectionTrait, EntityTrait};
use serde_json::json;
use stacks_core::entity::enums::{JobStatus, Role};
use stacks_core::entity::job;
use stacks_core::jobs::{JobContext, JobRunner};
use stacks_link::wire::{ConfirmPairing, EndLink, problems};
use stacks_link::{SecretKey, Token};
use support::pairing::Pairings;
use support::peers::{Beam, trusting};
use support::{Credentials, Env, TestUser, problem};
use uuid::Uuid;

const CONFIRM: &str = "/api/v1/peer/pairings/confirm";
const END: &str = "/api/v1/peer/links/end";
const CONNECTIONS: &str = "/api/v1/connections";

/// A Stacks server connected to two Beam servers, Den and Attic.
struct World {
    env: Env,
    den: Beam,
    attic: Beam,
    /// Den's pairings.
    pairings: Pairings,
}

async fn world() -> Option<World> {
    let mut env = Env::new().await?;
    let (den, attic) = (Beam::start("Den").await, Beam::start("Attic").await);
    env.start_with(&trusting(&[&den, &attic]));
    let pairings = den.pairs_with(env.peers.public_key().unwrap()).await;
    Some(World {
        env,
        den,
        attic,
        pairings,
    })
}

impl World {
    async fn pairing(
        &self,
        client: &TestClient<App>,
        step: &str,
        user: &TestUser,
        code: &Token,
    ) -> TestResponse {
        let server = self.den.key.fingerprint().to_string();
        client
            .post(&format!("{CONNECTIONS}/pairings/{step}"))
            .session(user)
            .json(&json!({ "server": server, "code": code.expose() }))
            .send()
            .await
    }

    /// Approve `code`. Returns where the browser goes.
    async fn approve(&self, client: &TestClient<App>, user: &TestUser, code: &Token) -> String {
        let response = self.pairing(client, "approve", user, code).await;
        response.assert_status(StatusCode::OK);
        response.json::<ApprovedPairing>().continue_url
    }

    /// `body` to `path`, as `beam` signs it.
    async fn signed(
        &self,
        client: &TestClient<App>,
        beam: &Beam,
        path: &str,
        body: &impl serde::Serialize,
    ) -> TestResponse {
        let body = serde_json::to_vec(body).unwrap();
        let request = client.post(path).body("application/json", body.clone());
        let own = self.env.fingerprint();
        beam.sign(request, ("POST", path), &body, &own, SignedDuration::ZERO)
            .send()
            .await
    }

    async fn confirm(&self, client: &TestClient<App>, confirm: &ConfirmPairing) -> TestResponse {
        self.signed(client, &self.den, CONFIRM, confirm).await
    }

    /// Link `user` to the Beam account `account`, the whole way.
    async fn link(&self, client: &TestClient<App>, user: &TestUser, account: &str) -> Uuid {
        let session = format!("{account}'s browser");
        let code = self.pairings.begin(&session, account);
        let url = self.approve(client, user, &code).await;
        let confirm = self.pairings.arrive(&session, &url).unwrap();
        self.confirm(client, &confirm)
            .await
            .assert_status(StatusCode::NO_CONTENT);
        confirm.link
    }

    async fn connections(&self, client: &TestClient<App>, user: &TestUser) -> Vec<Connection> {
        let response = client.get(CONNECTIONS).session(user).send().await;
        response.assert_status(StatusCode::OK);
        response.json::<Page<Connection>>().items
    }

    async fn state(&self, client: &TestClient<App>, user: &TestUser) -> Option<ConnectionState> {
        self.connections(client, user)
            .await
            .first()
            .map(|c| c.state)
    }

    async fn disconnect(
        &self,
        client: &TestClient<App>,
        user: &TestUser,
        id: Uuid,
    ) -> TestResponse {
        client
            .delete(&format!("{CONNECTIONS}/{id}"))
            .session(user)
            .send()
            .await
    }

    /// Run the jobs that are due, after making every waiting one due.
    async fn run_jobs(&self) {
        let db = &self.env.db.db;
        self.sql("UPDATE jobs SET run_at = now() WHERE status = 'pending'")
            .await;
        let ctx = JobContext::new(db.clone(), Arc::new(self.env.metadata.clone()))
            .with_peers(self.env.peers.clone());
        JobRunner::new(ctx).run_once().await.unwrap();
    }

    async fn sql(&self, sql: &str) {
        self.env.db.db.execute_unprepared(sql).await.unwrap();
    }
}

fn protocol(slug: &str) -> String {
    format!("{}{slug}", problems::BASE)
}

macro_rules! world {
    () => {
        match world().await {
            Some(world) => world,
            None => return,
        }
    };
}

#[path = "connections/unmatched.rs"]
mod unmatched;

#[tokio::test]
async fn an_account_is_linked_used_and_disconnected_while_beam_is_down() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let eve = w.env.user(Role::User).await;
    let code = w.pairings.begin("tab", "ada-on-beam");

    let response = w.pairing(&client, "lookup", &ada, &code).await;
    response.assert_status(StatusCode::OK);
    assert_eq!(
        response.json::<PairingOffer>(),
        PairingOffer {
            server: "Den".into(),
            beam_account: "ada-on-beam".into(),
            cancel_url: "https://den.example.test/connect/stacks#cancelled".into(),
        }
    );
    // Looking spends nothing, and so does cancelling, which is only leaving.
    assert!(w.pairings.redeemed_by(&code).is_none());

    // The browser goes back to the configured address, and there is no link
    // before it arrives.
    let url = w.approve(&client, &ada, &code).await;
    assert!(url.starts_with("https://den.example.test/connect/stacks#confirmation="));
    let told = w.pairings.redeemed_by(&code).unwrap();
    assert_eq!(told.id, ada.id().to_string());
    assert_eq!(told.display_name, ada.user.display_name);
    assert!(w.connections(&client, &ada).await.is_empty());

    // In another session, Beam has nothing to confirm.
    w.pairings.begin("other tab", "mallory");
    assert!(w.pairings.arrive("other tab", &url).is_none());
    let confirm = w.pairings.arrive("tab", &url).unwrap();
    // Nor does the confirmation work for another peer, or another link.
    let response = w.signed(&client, &w.attic, CONFIRM, &confirm).await;
    response.assert_problem(StatusCode::NOT_FOUND, &protocol(problems::PAIRING_REFUSED));
    let elsewhere = ConfirmPairing {
        link: Uuid::now_v7(),
        ..confirm.clone()
    };
    let response = w.confirm(&client, &elsewhere).await;
    response.assert_problem(StatusCode::NOT_FOUND, &protocol(problems::PAIRING_REFUSED));
    assert!(w.connections(&client, &ada).await.is_empty());

    // The answer to the first call may be lost, so it can be repeated.
    for _ in 0..2 {
        let response = w.confirm(&client, &confirm).await;
        response.assert_status(StatusCode::NO_CONTENT);
    }
    let [link] = <[Connection; 1]>::try_from(w.connections(&client, &ada).await).unwrap();
    assert_eq!(
        (link.id, link.state),
        (confirm.link, ConnectionState::Active)
    );
    assert_eq!((&*link.server, &*link.beam_account), ("Den", "ada-on-beam"));
    assert!(w.connections(&client, &eve).await.is_empty());

    // Another peer cannot end it, and does not learn that it exists.
    let end = EndLink { link: link.id };
    let response = w.signed(&client, &w.attic, END, &end).await;
    response.assert_status(StatusCode::NO_CONTENT);
    assert_eq!(w.state(&client, &ada).await, Some(ConnectionState::Active));

    // While the account is deactivated, the link is suspended.
    w.sql("UPDATE users SET deactivated_at = now()").await;
    let response = w.confirm(&client, &confirm).await;
    response.assert_problem(StatusCode::FORBIDDEN, &protocol(problems::LINK_SUSPENDED));
    w.sql("UPDATE users SET deactivated_at = NULL").await;
    let response = w.confirm(&client, &confirm).await;
    response.assert_status(StatusCode::NO_CONTENT);

    // One link per server.
    let second = w.pairings.begin("tab", "ada-on-beam");
    for step in ["lookup", "approve"] {
        let response = w.pairing(&client, step, &ada, &second).await;
        response.assert_problem(StatusCode::CONFLICT, &problem("already-connected"));
    }
    assert!(w.pairings.redeemed_by(&second).is_none());

    // Disconnected with Beam down: over at once here, and told later.
    w.pairings.set_down(true);
    let response = w.disconnect(&client, &eve, link.id).await;
    response.assert_problem(StatusCode::NOT_FOUND, &problem("connection-not-found"));
    for _ in 0..2 {
        let response = w.disconnect(&client, &ada, link.id).await;
        response.assert_status(StatusCode::NO_CONTENT);
    }
    let ended = &w.connections(&client, &ada).await[0];
    assert_eq!(ended.state, ConnectionState::Ended);
    assert!(ended.ended_at.is_some());
    let response = w.confirm(&client, &confirm).await;
    response.assert_problem(StatusCode::GONE, &protocol(problems::LINK_ENDED));
    w.run_jobs().await;
    let [waiting] = &job::Entity::find().all(&w.env.db.db).await.unwrap()[..] else {
        panic!("one job, however often the link was ended");
    };
    assert_eq!(waiting.status, JobStatus::Pending);
    assert!(waiting.error.as_ref().unwrap().contains("Den"));
    w.pairings.set_down(false);
    w.run_jobs().await;
    assert_eq!(w.pairings.told_ended(), [link.id]);

    // The way is free for a new one, in place of the ended one.
    let again = w.link(&client, &ada, "ada-on-beam").await;
    let listed = w.connections(&client, &ada).await;
    assert_eq!(listed.iter().map(|c| c.id).collect::<Vec<_>>(), [again]);

    client.assert_conformance();
}

#[tokio::test]
async fn every_refusal_of_a_pairing_says_why() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let eve = w.env.user(Role::User).await;
    let refused = problem("pairing-refused");

    let unknown = Token::generate().unwrap();
    let expired = w.pairings.begin("tab", "ada");
    w.pairings.expire(&expired);
    let used = w.pairings.begin("tab", "ada");
    w.approve(&client, &eve, &used).await;
    for code in [&unknown, &expired, &used] {
        for step in ["lookup", "approve"] {
            let response = w.pairing(&client, step, &ada, code).await;
            response.assert_problem(StatusCode::NOT_FOUND, &refused);
        }
    }

    // A server the administrator did not name is never called.
    let (stranger, _) = SecretKey::generate().unwrap();
    for server in [stranger.fingerprint().to_string(), "Den".to_owned()] {
        for step in ["lookup", "approve"] {
            client
                .post(&format!("{CONNECTIONS}/pairings/{step}"))
                .session(&ada)
                .json(&json!({ "server": server, "code": unknown.expose() }))
                .send()
                .await
                .assert_problem(StatusCode::NOT_FOUND, &problem("beam-server-not-found"));
        }
    }

    // An outage is told apart, and approving again picks the pairing up.
    let code = w.pairings.begin("tab", "ada");
    w.pairings.set_down(true);
    for step in ["lookup", "approve"] {
        let response = w.pairing(&client, step, &ada, &code).await;
        response.assert_problem(StatusCode::BAD_GATEWAY, &problem("beam-server-unavailable"));
    }
    w.pairings.set_down(false);
    let first = w.approve(&client, &ada, &code).await;
    // An answer that was lost on the way to the browser: the code is still
    // this pairing's, and the newest confirmation is the one that counts.
    let url = w.approve(&client, &ada, &code).await;
    let stale = w.pairings.arrive("tab", &first).unwrap();
    let response = w.confirm(&client, &stale).await;
    response.assert_problem(StatusCode::NOT_FOUND, &protocol(problems::PAIRING_REFUSED));

    // The confirmation expires as well.
    let confirm = w.pairings.arrive("tab", &url).unwrap();
    w.sql("UPDATE beam_pairings SET expires_at = now()").await;
    let response = w.confirm(&client, &confirm).await;
    response.assert_problem(StatusCode::NOT_FOUND, &protocol(problems::PAIRING_REFUSED));
    assert!(w.connections(&client, &ada).await.is_empty());
    client.assert_conformance();
}

#[tokio::test]
async fn beam_ends_a_link_and_a_pairing_it_waits_for() {
    let w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let link = w.link(&client, &ada, "ada").await;
    let end = async |link| {
        let response = w.signed(&client, &w.den, END, &EndLink { link }).await;
        response.assert_status(StatusCode::NO_CONTENT);
    };
    // One that never existed, and one that ended, are fine too.
    for id in [Uuid::now_v7(), link, link] {
        end(id).await;
    }
    assert_eq!(w.state(&client, &ada).await, Some(ConnectionState::Ended));
    // Beam knows already.
    w.run_jobs().await;
    assert!(w.pairings.told_ended().is_empty());

    let code = w.pairings.begin("tab", "ada");
    let url = w.approve(&client, &ada, &code).await;
    let confirm = w.pairings.arrive("tab", &url).unwrap();
    end(confirm.link).await;
    let response = w.confirm(&client, &confirm).await;
    response.assert_problem(StatusCode::NOT_FOUND, &protocol(problems::PAIRING_REFUSED));
    client.assert_conformance();
}

#[tokio::test]
async fn a_link_waits_for_a_server_the_administrator_removed() {
    let mut w = world!();
    let client = w.env.client();
    let ada = w.env.user(Role::User).await;
    let link = w.link(&client, &ada, "ada").await;
    w.env.start_with(&trusting(&[&w.attic]));
    let without = w.env.client();
    assert_eq!(
        w.state(&without, &ada).await,
        Some(ConnectionState::ServerRemoved)
    );
    let response = w.disconnect(&without, &ada, link).await;
    response.assert_status(StatusCode::NO_CONTENT);
    assert_eq!(w.state(&without, &ada).await, Some(ConnectionState::Ended));
    // There is nobody to tell.
    w.run_jobs().await;
    let jobs = job::Entity::find().all(&w.env.db.db).await.unwrap();
    assert_eq!(jobs[0].status, JobStatus::Completed);
    without.assert_conformance();
}

/// Every response the operations of both areas declare, by the shortest way.
#[tokio::test]
async fn every_declared_response_is_sent() {
    let mut w = world!();
    let unlinked = {
        let peers = std::mem::take(&mut w.env.peers);
        let client = w.env.client();
        w.env.peers = peers;
        client
    };
    unlinked
        .get("/api/v1/peer/key")
        .send()
        .await
        .assert_problem(StatusCode::NOT_FOUND, &problem("link-not-configured"));
    let client = w.env.client();
    client
        .get("/api/v1/peer/key")
        .send()
        .await
        .assert_status(StatusCode::OK);
    let ada = w.env.user(Role::User).await;

    let code = w.pairings.begin("tab", "ada");
    w.pairing(&client, "lookup", &ada, &code).await;
    w.pairing(&client, "lookup", &ada, &Token::generate().unwrap())
        .await;
    let url = w.approve(&client, &ada, &code).await;
    w.pairing(&client, "approve", &ada, &Token::generate().unwrap())
        .await;
    let confirm = w.pairings.arrive("tab", &url).unwrap();
    w.signed(&client, &w.attic, CONFIRM, &confirm).await;
    w.confirm(&client, &confirm).await;
    for step in ["lookup", "approve"] {
        w.pairing(&client, step, &ada, &code).await;
    }
    w.every_unmatched_response(&client, &ada, confirm.link)
        .await;
    w.sql("UPDATE users SET deactivated_at = now()").await;
    w.confirm(&client, &confirm).await;
    w.sql("UPDATE users SET deactivated_at = NULL").await;
    w.disconnect(&client, &ada, confirm.link).await;
    w.confirm(&client, &confirm).await;
    w.signed(&client, &w.den, END, &EndLink { link: confirm.link })
        .await;
    w.pairings.set_down(true);
    let code = w.pairings.begin("tab", "ada");
    for step in ["lookup", "approve"] {
        w.pairing(&client, step, &ada, &code).await;
    }
    let degraded = w.env.degraded_client().await;
    for step in ["lookup", "approve"] {
        let response = w.pairing(&degraded, step, &ada, &code).await;
        response.assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    }
    degraded.assert_conformance();

    w.env.beam = Some(Beam::start("Shed").await);
    let shed = w.env.beam.as_ref().unwrap();
    w.env.start_with(&trusting(&[&w.den, shed]));
    for tag in ["connections", "peers"] {
        support::sweep::sweep(&w.env, tag).await;
    }
    // A signed request needs the database before its operation does, so this
    // breaks only what the operations read.
    w.sql("ALTER TABLE beam_pairings RENAME TO gone").await;
    let client = w.env.client();
    for (path, body) in [
        (CONFIRM, serde_json::to_value(&confirm).unwrap()),
        (END, json!({ "link": confirm.link })),
    ] {
        let response = w.signed(&client, &w.den, path, &body).await;
        response.assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    }
    client.assert_conformance();
    for tag in ["connections", "peers"] {
        w.env.assert_covered(tag);
    }
}
