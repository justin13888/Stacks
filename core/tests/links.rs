//! Links with Beam servers where two things happen at once, or one side does
//! not know what the other did. `api/tests/connections.rs` follows the whole
//! flow through the API.

mod common;

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, TransactionTrait,
};
use serde_json::json;
use stacks_core::config::models::{BeamServerConfig, LinkConfig};
use stacks_core::entity::enums::{JobStatus, JobType, LinkState};
use stacks_core::entity::{beam_link, beam_pairing, job, user};
use stacks_core::jobs::handlers::link_end::{self, LinkEndPayload};
use stacks_core::jobs::{JobContext, JobError, JobRunner, repo};
use stacks_core::links::pairing::{ConfirmError, PairingError};
use stacks_core::links::{LinkRefusal, Links};
use stacks_core::media::{CameoProvider, ProviderSettings};
use stacks_core::peers::Peers;
use stacks_core::user::{PurgeConfirmation, UserService, purge};
use stacks_link::wire::problems;
use stacks_link::{SecretKey, Token};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A Beam server that redeems every code for one account.
struct Beam {
    server: MockServer,
    fingerprint: String,
    peers: Arc<Peers>,
}

impl Beam {
    async fn start(account: &str) -> Self {
        let server = MockServer::start().await;
        let (key, _) = SecretKey::generate().unwrap();
        let (_, own) = SecretKey::generate().unwrap();
        let fingerprint = key.fingerprint().to_string();
        let config = LinkConfig {
            key: Some(own.expose().to_owned()),
            beam_servers: vec![BeamServerConfig {
                name: "Den".into(),
                address: "https://den.example.test".into(),
                server_address: Some(server.uri()),
                allow_http: true,
                fingerprint: fingerprint.clone(),
            }],
        };
        let beam = Self {
            server,
            fingerprint,
            peers: Arc::new(Peers::new(&config).unwrap()),
        };
        let redeemed = json!({ "account": { "id": account, "display_name": "ada" } });
        let redeemed = ResponseTemplate::new(200).set_body_json(redeemed);
        beam.answer("/v1/peer/pairings/redeem", redeemed).await;
        beam
    }

    async fn answer(&self, at: &str, with: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path(at))
            .respond_with(with)
            .mount(&self.server)
            .await;
    }

    fn links(&self, t: &common::TestDb) -> Links {
        Links::new(t.db.clone(), self.peers.clone())
    }

    /// Approve a new code as `user`. Returns what Beam then confirms.
    async fn approved(&self, t: &common::TestDb, user: &user::Model) -> (Uuid, Token) {
        let code = Token::generate().unwrap();
        let url = self
            .links(t)
            .approve(user, &self.fingerprint, code)
            .await
            .unwrap();
        let (_, confirmation) = url.split_once("#confirmation=").unwrap();
        let sent = self.server.received_requests().await.unwrap();
        let redeemed: serde_json::Value = sent.last().unwrap().body_json().unwrap();
        let link = redeemed["link"].as_str().unwrap().parse().unwrap();
        (link, confirmation.parse().unwrap())
    }

    async fn linked(&self, t: &common::TestDb, user: &user::Model) -> Uuid {
        let (link, confirmation) = self.approved(t, user).await;
        self.links(t)
            .confirm("Den", link, &confirmation)
            .await
            .unwrap();
        link
    }

    fn jobs(&self, t: &common::TestDb) -> JobContext {
        let metadata = CameoProvider::new("key", &ProviderSettings::default()).unwrap();
        JobContext::new(t.db.clone(), Arc::new(metadata)).with_peers(self.peers.clone())
    }
}

/// What is queued to be told, in the order the links ended.
async fn told(t: &common::TestDb) -> Vec<Uuid> {
    job::Entity::find()
        .filter(job::Column::JobType.eq(JobType::LinkEnd))
        .order_by_asc(job::Column::Id)
        .all(&t.db)
        .await
        .unwrap()
        .into_iter()
        .map(|job| {
            let payload: LinkEndPayload = serde_json::from_value(job.payload.unwrap()).unwrap();
            payload.link
        })
        .collect()
}

#[tokio::test]
async fn a_beam_account_linked_anew_leaves_its_old_link() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let (ada, eve) = (common::user(&t.db).await, common::user(&t.db).await);
    let old = beam.linked(&t, &ada).await;
    let new = beam.linked(&t, &eve).await;
    let links = beam.links(&t);
    assert_eq!(
        links.of_user(ada.id).await.unwrap()[0].state,
        LinkState::Ended
    );
    assert_eq!(links.of_user(eve.id).await.unwrap()[0].id, new);
    assert!(matches!(
        links.of_peer("Den", old).await,
        Err(LinkRefusal::Ended)
    ));
    assert_eq!(links.of_peer("Den", new).await.unwrap().user_id, eve.id);
    assert_eq!(told(&t).await, [old]);
}

#[tokio::test]
async fn of_two_pairings_approved_at_once_one_becomes_the_link() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let ada = common::user(&t.db).await;
    let one = beam.approved(&t, &ada).await;
    let two = beam.approved(&t, &ada).await;
    let links = beam.links(&t);
    let confirm = async |(link, confirmation): &(Uuid, Token)| {
        links.confirm("Den", *link, confirmation).await
    };
    let outcomes = tokio::join!(confirm(&one), confirm(&two));
    let made = match outcomes {
        (Ok(()), Err(ConfirmError::Refused)) => one.0,
        (Err(ConfirmError::Refused), Ok(())) => two.0,
        other => panic!("{other:?}"),
    };
    let listed = links.of_user(ada.id).await.unwrap();
    assert_eq!(listed.iter().map(|l| l.id).collect::<Vec<_>>(), [made]);
}

#[tokio::test]
async fn a_code_is_kept_for_who_approved_it_and_for_its_link() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let links = beam.links(&t);
    let (ada, eve) = (common::user(&t.db).await, common::user(&t.db).await);
    let code = Token::generate().unwrap();
    for _ in 0..2 {
        links
            .approve(&ada, &beam.fingerprint, code.clone())
            .await
            .unwrap();
    }
    let sent = beam.server.received_requests().await.unwrap();
    let link = |at: usize| sent[at].body_json::<serde_json::Value>().unwrap()["link"].clone();
    assert_eq!(
        link(0),
        link(1),
        "Beam accepts a repeat only for the same link"
    );
    let stolen = links.approve(&eve, &beam.fingerprint, code).await;
    assert!(matches!(stolen, Err(PairingError::Refused)), "{stolen:?}");
    assert_eq!(common::count(&t.db, "beam_pairings").await, 1);

    // What expired goes when the next one begins.
    t.db.execute_unprepared("UPDATE beam_pairings SET expires_at = now()")
        .await
        .unwrap();
    beam.approved(&t, &eve).await;
    assert_eq!(common::count(&t.db, "beam_pairings").await, 1);
}

/// An approval that succeeds only on a late retry still gives Beam the whole
/// time to bring the confirmation back.
#[tokio::test]
async fn a_confirmation_lasts_ten_minutes_from_its_redemption() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let links = beam.links(&t);
    let ada = common::user(&t.db).await;
    let code = Token::generate().unwrap();
    let approve = async || {
        let approved = links.approve(&ada, &beam.fingerprint, code.clone()).await;
        approved.unwrap();
    };
    approve().await;
    t.db.execute_unprepared("UPDATE beam_pairings SET expires_at = now() + interval '10 seconds'")
        .await
        .unwrap();
    let before = Utc::now();
    approve().await;
    let pairing = beam_pairing::Entity::find().one(&t.db).await.unwrap();
    let lasts = pairing.unwrap().expires_at.to_utc() - before;
    assert!(lasts >= TimeDelta::seconds(599), "{lasts}");
}

/// Beam ends the pairing while it is being asked to redeem the code: the user
/// is refused, not sent back with a confirmation that is worth nothing.
#[tokio::test]
async fn an_end_during_the_redemption_refuses_the_approval() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let ada = common::user(&t.db).await;
    let (asked, mut link) = tokio::sync::mpsc::unbounded_channel::<Uuid>();
    let (answer, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    Mock::given(method("POST"))
        .and(path("/v1/peer/pairings/redeem"))
        .respond_with(move |request: &Request| {
            let redeem: serde_json::Value = request.body_json().unwrap();
            asked
                .send(redeem["link"].as_str().unwrap().parse().unwrap())
                .unwrap();
            // The mock server has a thread of its own to wait on.
            held.lock().unwrap().recv().unwrap();
            let account = json!({ "id": "7", "display_name": "ada" });
            ResponseTemplate::new(200).set_body_json(json!({ "account": account }))
        })
        .with_priority(1)
        .mount(&beam.server)
        .await;
    let links = beam.links(&t);
    let end = async {
        let link = link.recv().await.unwrap();
        links.end_by_peer("Den", link).await.unwrap();
        answer.send(()).unwrap();
    };
    let code = Token::generate().unwrap();
    let (approved, ()) = tokio::join!(links.approve(&ada, &beam.fingerprint, code), end);
    assert!(
        matches!(approved, Err(PairingError::Refused)),
        "{approved:?}"
    );
    assert_eq!(common::count(&t.db, "beam_pairings").await, 0);
}

#[tokio::test]
async fn an_answer_that_names_no_account_makes_no_link() {
    let t = test_db!();
    let beam = Beam::start("").await;
    let ada = common::user(&t.db).await;
    let refused = beam
        .links(&t)
        .approve(&ada, &beam.fingerprint, Token::generate().unwrap())
        .await;
    assert!(
        matches!(refused, Err(PairingError::Unavailable(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_deactivated_user_gains_no_link() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let ada = common::user(&t.db).await;
    let (link, confirmation) = beam.approved(&t, &ada).await;
    let users = UserService::new(t.db.clone());
    users.deactivate(ada.id).await.unwrap();
    let links = beam.links(&t);
    let confirmed = links.confirm("Den", link, &confirmation).await;
    assert!(matches!(confirmed, Err(ConfirmError::Refused)));
    users.reactivate(ada.id).await.unwrap();
    let link = beam.linked(&t, &ada).await;
    users.deactivate(ada.id).await.unwrap();
    assert!(matches!(
        links.of_peer("Den", link).await,
        Err(LinkRefusal::Suspended)
    ));
}

#[tokio::test]
async fn a_purge_ends_the_links_and_tells_their_servers() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let (admin, ada) = (common::user(&t.db).await, common::user(&t.db).await);
    let link = beam.linked(&t, &ada).await;
    let users = UserService::new(t.db.clone());
    users.deactivate(ada.id).await.unwrap();
    let confirm = PurgeConfirmation {
        user_id: ada.id,
        confirmed_id: ada.id,
    };
    purge(&t.db, admin.id, confirm).await.unwrap();
    assert_eq!(told(&t).await, [link]);
    assert!(matches!(
        beam.links(&t).of_peer("Den", link).await,
        Err(LinkRefusal::Ended)
    ));

    // The server says it ended its own side already: that is told as well.
    let ended = json!({ "type": format!("{}{}", problems::BASE, problems::LINK_ENDED) });
    let ended = ResponseTemplate::new(410).set_body_json(ended);
    beam.answer("/v1/peer/links/end", ended).await;
    assert_eq!(JobRunner::new(beam.jobs(&t)).run_once().await.unwrap(), 1);
    let job = job::Entity::find().one(&t.db).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Completed);
}

#[tokio::test]
async fn a_server_that_does_not_listen_is_told_again() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let ctx = beam.jobs(&t);
    let payload = LinkEndPayload {
        peer: "Den".into(),
        link: Uuid::now_v7(),
    };
    let failed = link_end::handle(&ctx, payload).await.unwrap_err();
    assert!(matches!(&failed, JobError::ExecutionFailed(why) if why.contains("Den")));
    let senseless = repo::build_job(JobType::LinkEnd, Some(json!({ "peer": 1 })), 1);
    repo::enqueue_job(&t.db, senseless).await.unwrap();
    JobRunner::new(ctx).run_once().await.unwrap();
    let job = job::Entity::find().one(&t.db).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Failed);
}

/// Beam's end of a pairing meets the confirmation that completes it: whoever
/// comes first, no link is left standing.
#[tokio::test]
async fn an_end_during_the_confirmation_is_not_lost() {
    let t = test_db!();
    let beam = Beam::start("7").await;
    let ada = common::user(&t.db).await;
    let (link, confirmation) = beam.approved(&t, &ada).await;
    let links = beam.links(&t);
    // Hold the confirmation back at its last step: it has the pairing, and
    // waits to learn whether this other link of the account is there to stay.
    let other = t.second_pool().await;
    let hold = other.begin().await.unwrap();
    let eve = common::user(&t.db).await;
    hold.execute_unprepared(&format!(
        "INSERT INTO beam_links (user_id, peer, beam_account_id, beam_account_name) \
         VALUES ('{}', 'Den', '7', 'ada')",
        eve.id
    ))
    .await
    .unwrap();
    let end = async {
        common::until_blocked(&other).await;
        let release = async {
            // Long enough for the end to get as far as it can.
            tokio::time::sleep(Duration::from_millis(200)).await;
            hold.rollback().await.unwrap();
        };
        let (ended, ()) = tokio::join!(links.end_by_peer("Den", link), release);
        ended.unwrap();
    };
    let (confirmed, ()) = tokio::join!(links.confirm("Den", link, &confirmation), end);
    confirmed.unwrap();
    let standing = beam_link::Entity::find()
        .filter(beam_link::Column::State.eq(LinkState::Active))
        .one(&t.db)
        .await
        .unwrap();
    assert_eq!(standing, None);
}
