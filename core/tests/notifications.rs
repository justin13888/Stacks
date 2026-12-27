//! Notifications end to end below the HTTP API, against PostgreSQL 18, a
//! fake homeserver and a fake SMTP server: who is told and where, what an
//! outage, a restart mid-send, a repeated event, a rate limit and wrong
//! credentials do, and that nothing recorded holds a secret.

mod common;
#[path = "notifications/homeserver.rs"]
mod homeserver;
#[path = "notifications/mailserver.rs"]
mod mailserver;

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use homeserver::{Homeserver, error};
use mailserver::{MailServer, PASSWORD};
use sea_orm::{ConnectionTrait, DatabaseConnection, EntityTrait};
use stacks_core::config::models::{MatrixConfig, NotificationsConfig, SmtpConfig};
use stacks_core::entity::enums::{ChannelType, NotificationEventType};
use stacks_core::entity::notification_batch;
use stacks_core::media::Provider;
use stacks_core::media::id::EpisodeId;
use stacks_core::notifications::{Channels, Dispatcher, NotificationEvent, outbox, preferences};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use wiremock::ResponseTemplate;

const ADA: &str = "@ada:hs.test";

/// The channels under test, and a clock the test moves on.
struct Stacks {
    t: common::TestDb,
    channels: Arc<Channels>,
    dispatcher: Dispatcher,
    now: DateTime<Utc>,
}

impl Stacks {
    async fn new(matrix: Option<MatrixConfig>, smtp: Option<SmtpConfig>) -> Option<Self> {
        let t = common::TestDb::new().await?;
        let channels = Arc::new(Channels::new(&NotificationsConfig { matrix, smtp }).unwrap());
        Some(Self {
            dispatcher: Dispatcher::new(t.db.clone(), channels.clone()),
            channels,
            t,
            now: Utc::now(),
        })
    }

    fn db(&self) -> &DatabaseConnection {
        &self.t.db
    }

    /// A user who hears about everything, at the address on each channel.
    async fn ada(&self) -> Uuid {
        let user = common::listener(self.db()).await;
        self.address(user.id, Some("ada@example.test"), true, Some(ADA))
            .await;
        user.id
    }

    async fn address(&self, user: Uuid, email: Option<&str>, verified: bool, id: Option<&str>) {
        let text = |v: Option<&str>| v.map_or("NULL".to_owned(), |v| format!("'{v}'"));
        self.sql(&format!(
            "UPDATE users SET email = {}, email_verified = {verified}, matrix_id = {} \
             WHERE id = '{user}'",
            text(email),
            text(id)
        ))
        .await;
    }

    async fn sql(&self, sql: &str) {
        self.db().execute_unprepared(sql).await.unwrap();
    }

    /// Raise the alert of episode `n` for `user`.
    async fn raise(&self, user: Uuid, n: u32) -> u64 {
        outbox::enqueue(self.db(), &self.channels.configured(), &[user], &episode(n))
            .await
            .unwrap()
    }

    /// One pass, now. Returns how many messages were delivered.
    async fn pass(&self) -> u64 {
        self.dispatcher
            .pass(self.now, &CancellationToken::new())
            .await
            .unwrap()
    }

    fn later(&mut self, by: TimeDelta) {
        self.now += by;
    }

    async fn waiting(&self, channel: ChannelType) -> u64 {
        outbox::backlog(self.db(), channel).await.unwrap().waiting
    }

    async fn batches(&self) -> Vec<notification_batch::Model> {
        notification_batch::Entity::find()
            .all(self.db())
            .await
            .unwrap()
    }
}

fn episode(n: u32) -> NotificationEvent {
    NotificationEvent::NewEpisode {
        title: "A Show".into(),
        episode: EpisodeId::new(Provider::Tmdb, 1, 1, n),
    }
}

/// Nothing an operator reads may hold a credential, an address or the
/// message.
fn assert_no_secret(text: &str) {
    for secret in [
        homeserver::TOKEN,
        PASSWORD,
        "ada@",
        ADA,
        "A Show",
        "may not do this",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[tokio::test]
async fn an_alert_goes_to_each_configured_channel_and_the_room_is_reused() {
    let (hs, mail) = (Homeserver::start().await, MailServer::start().await);
    let Some(mut s) = Stacks::new(Some(hs.config()), Some(mail.config(PASSWORD))).await else {
        return;
    };
    let ada = s.ada().await;
    assert_eq!(s.raise(ada, 1).await, 2, "one alert per channel");
    assert_eq!(s.pass().await, 2);
    let text = "New episode of A Show\n\nSeason 1, episode 1 is out.";
    assert_eq!(hs.messages(), [text]);
    {
        let state = mail.state();
        let [(to, message)] = state.mail.as_slice() else {
            panic!("one mail");
        };
        assert_eq!(to, "ada@example.test");
        assert!(message.contains("Subject: New episode of A Show"));
        assert!(message.contains("Season 1, episode 1 is out."));
    }

    // Joined, then left: the next alert re-invites to the same room.
    hs.state().rooms[0].membership = "leave";
    s.raise(ada, 2).await;
    s.later(TimeDelta::seconds(10));
    assert_eq!(s.pass().await, 2);
    assert_eq!(hs.state().rooms.len(), 1);
    assert_eq!(hs.state().rooms[0].membership, "invite");

    // A room the bot is no longer in is replaced, once.
    hs.state().rooms[0].usable = false;
    s.raise(ada, 3).await;
    s.raise(ada, 4).await;
    assert_eq!(s.pass().await, 2);
    let state = hs.state();
    assert_eq!(state.rooms.len(), 2);
    assert_eq!(state.rooms[1].messages.len(), 1);
    assert_eq!(state.rooms[1].user, ADA);
}

#[tokio::test]
async fn after_an_outage_the_waiting_alerts_arrive_as_one_message() {
    let (hs, mail) = (Homeserver::start().await, MailServer::start().await);
    let Some(mut s) = Stacks::new(Some(hs.config()), Some(mail.config(PASSWORD))).await else {
        return;
    };
    let ada = s.ada().await;
    hs.state().failing = Some(error(503, "M_UNKNOWN"));
    mail.state().closed = Some("421 not now");
    for n in 1..=3 {
        s.raise(ada, n).await;
        assert_eq!(s.pass().await, 0);
        s.later(TimeDelta::minutes(15));
    }
    // Nothing was fixed into a message, and nothing is lost.
    assert!(s.batches().await.is_empty());
    for channel in [ChannelType::Matrix, ChannelType::Email] {
        assert_eq!(s.waiting(channel).await, 3);
        let health = s.channels.health(channel);
        assert_eq!(health.up, Some(false));
        assert_no_secret(health.error.as_deref().unwrap());
    }

    hs.state().failing = None;
    mail.state().closed = None;
    assert_eq!(s.pass().await, 2);
    let [message] = hs.messages().try_into().unwrap();
    assert!(message.starts_with("3 notifications from Stacks"));
    for n in 1..=3 {
        assert!(
            message.contains(&format!("episode {n} is out")),
            "{message}"
        );
    }
    assert_eq!(mail.state().mail.len(), 1);
    assert_eq!(s.waiting(ChannelType::Matrix).await, 0);
    assert_eq!(s.channels.health(ChannelType::Matrix).up, Some(true));
    s.later(TimeDelta::days(1));
    assert_eq!(s.pass().await, 0, "each alert is sent once");
}

/// A crash after the homeserver took the message and before Stacks recorded
/// it: the retry carries the same text under the same transaction id, though
/// another alert came in meanwhile.
#[tokio::test]
async fn a_restart_mid_send_repeats_the_same_message_under_the_same_id() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    s.raise(ada, 2).await;
    hs.state().slow_send = Some(Duration::from_secs(60));
    let in_flight = |now, shutdown: &CancellationToken| {
        let (dispatcher, shutdown) = (s.dispatcher.clone(), shutdown.clone());
        tokio::spawn(async move { dispatcher.pass(now, &shutdown).await })
    };
    let until_sent = async |n: usize| {
        for _ in 0..400 {
            let sends = hs.state().requests.clone();
            if sends.iter().filter(|r| r.contains("/send/")).count() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("send {n} never reached the homeserver");
    };

    // Shut down cleanly mid-send: the batch is handed back.
    let shutdown = CancellationToken::new();
    let stopping = in_flight(s.now, &shutdown);
    until_sent(1).await;
    shutdown.cancel();
    assert_eq!(stopping.await.unwrap().unwrap(), 0);

    // The next process takes it at once, and is killed mid-send.
    let crashing = in_flight(s.now + TimeDelta::seconds(10), &CancellationToken::new());
    until_sent(2).await;
    crashing.abort();
    let _ = crashing.await;

    // The one after that leaves it alone until the claim has run out.
    hs.state().slow_send = None;
    s.raise(ada, 3).await;
    s.channels = Arc::new(
        Channels::new(&NotificationsConfig {
            matrix: Some(hs.config()),
            smtp: None,
        })
        .unwrap(),
    );
    s.dispatcher = Dispatcher::new(s.db().clone(), s.channels.clone());
    assert_eq!(s.pass().await, 0);
    s.later(TimeDelta::minutes(3));
    assert_eq!(s.pass().await, 2);

    let messages = hs.messages();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].starts_with("2 notifications from Stacks"));
    assert!(messages[1].contains("episode 3 is out"));
    let state = hs.state();
    let sends: Vec<&String> = state
        .requests
        .iter()
        .filter(|r| r.contains("/send/"))
        .collect();
    assert_eq!(sends.len(), 4);
    assert!(sends[0] == sends[1] && sends[1] == sends[2] && sends[2] != sends[3]);
}

#[tokio::test]
async fn a_mail_whose_answer_was_lost_is_repeated_with_its_message_id() {
    let mail = MailServer::start().await;
    let Some(mut s) = Stacks::new(None, Some(mail.config(PASSWORD))).await else {
        return;
    };
    let ada = s.ada().await;
    mail.state().forgetful = true;
    s.raise(ada, 1).await;
    assert_eq!(s.pass().await, 0);
    mail.state().forgetful = false;
    s.raise(ada, 2).await;
    s.later(TimeDelta::minutes(1));
    assert_eq!(s.pass().await, 2);
    let state = mail.state();
    let ids: Vec<&str> = state
        .mail
        .iter()
        .map(|(_, m)| m.lines().find(|l| l.starts_with("Message-ID:")).unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert!(ids[0].ends_with("@mail.test>"), "{}", ids[0]);
    assert_eq!(state.mail[0], state.mail[1]);
}

#[tokio::test]
async fn an_event_raised_twice_is_sent_once() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    let (first, second) = tokio::join!(s.raise(ada, 1), s.raise(ada, 1));
    assert_eq!(first + second, 1);
    assert_eq!(s.pass().await, 1);
    assert_eq!(s.raise(ada, 1).await, 0, "delivered already");
    s.later(TimeDelta::days(1));
    assert_eq!(s.pass().await, 0);
    assert_eq!(hs.messages().len(), 1);
}

#[tokio::test]
async fn a_rate_limit_is_waited_out_as_long_as_it_says() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    hs.state().send_failing =
        Some(error(429, "M_LIMIT_EXCEEDED").insert_header("retry-after", "300"));
    assert_eq!(s.pass().await, 0);
    hs.state().send_failing = None;
    let asked = hs.state().requests.len();
    s.later(TimeDelta::seconds(290));
    assert_eq!(s.pass().await, 0);
    assert_eq!(hs.state().requests.len(), asked, "left alone meanwhile");
    s.later(TimeDelta::seconds(20));
    assert_eq!(s.pass().await, 1);
    assert_eq!(hs.messages().len(), 1);
}

#[tokio::test]
async fn wrong_credentials_are_reported_at_startup_and_hold_nothing_else_up() {
    let (hs, mail) = (Homeserver::start().await, MailServer::start().await);
    let matrix = MatrixConfig {
        access_token: "wrong-t0ken".into(),
        ..hs.config()
    };
    let Some(s) = Stacks::new(Some(matrix), Some(mail.config("wr0ng"))).await else {
        return;
    };
    s.dispatcher.check_all(s.now).await;
    for (channel, status) in [(ChannelType::Matrix, "401"), (ChannelType::Email, "535")] {
        let health = s.channels.health(channel);
        assert_eq!(health.up, Some(false));
        let error = health.error.unwrap();
        assert!(error.contains(status), "{error}");
        assert!(!error.contains("wr"), "{error}");
        assert_no_secret(&error);
    }
    // Alerts are kept for when the credentials are right.
    let ada = s.ada().await;
    assert_eq!(s.raise(ada, 1).await, 2);
    assert_eq!(s.pass().await, 0);
    assert_eq!(s.waiting(ChannelType::Matrix).await, 1);

    let Some(right) = Stacks::new(Some(hs.config()), Some(mail.config(PASSWORD))).await else {
        return;
    };
    right.dispatcher.check_all(right.now).await;
    for channel in right.channels.configured() {
        assert_eq!(right.channels.health(channel).up, Some(true));
    }
}

#[tokio::test]
async fn only_an_address_the_provider_vouched_for_is_written_to() {
    let mail = MailServer::start().await;
    let Some(mut s) = Stacks::new(None, Some(mail.config(PASSWORD))).await else {
        return;
    };
    let ada = s.ada().await;
    s.address(ada, Some("ada@example.test"), false, Some(ADA))
        .await;
    assert_eq!(s.raise(ada, 1).await, 0, "unverified");
    s.address(ada, None, false, None).await;
    assert_eq!(s.raise(ada, 1).await, 0, "none at all");

    // An alert already waiting when the address goes keeps waiting for one.
    s.address(ada, Some("ada@example.test"), true, None).await;
    assert_eq!(s.raise(ada, 1).await, 1);
    s.address(ada, Some("ada@example.test"), false, None).await;
    assert_eq!(s.pass().await, 0);
    s.later(TimeDelta::days(30));
    s.address(ada, Some("new@example.test"), true, None).await;
    assert_eq!(s.pass().await, 1);
    assert_eq!(mail.state().mail[0].0, "new@example.test");

    // Nor is anyone told what they switched off.
    preferences::switch(s.db(), ada, NotificationEventType::NewEpisode, false)
        .await
        .unwrap();
    assert_eq!(s.raise(ada, 2).await, 0);
}

#[tokio::test]
async fn with_neither_channel_configured_nothing_is_queued_or_sent() {
    let Some(s) = Stacks::new(None, None).await else {
        return;
    };
    let ada = s.ada().await;
    assert!(s.channels.configured().is_empty());
    s.dispatcher.check_all(s.now).await;
    assert_eq!(s.raise(ada, 1).await, 0);
    assert_eq!(s.pass().await, 0);
    assert_eq!(common::count(s.db(), "notification_outbox").await, 0);
}

#[tokio::test]
async fn a_recipient_the_server_refuses_does_not_hold_the_others_up() {
    let mail = MailServer::start().await;
    let Some(mut s) = Stacks::new(None, Some(mail.config(PASSWORD))).await else {
        return;
    };
    let ada = s.ada().await;
    let bob = common::listener(s.db()).await;
    let eve = common::listener(s.db()).await;
    s.address(eve.id, Some("eve@example.test"), true, None)
        .await;
    mail.state().refused = vec![
        ("ada@example.test", "550 no ada@example.test here"),
        ("eve@example.test", "451 later"),
    ];
    for user in [ada, eve.id, bob.id] {
        s.raise(user, 1).await;
    }
    assert_eq!(s.pass().await, 1, "Bob's");
    assert_eq!(s.channels.health(ChannelType::Email).up, Some(true));
    let backlog = outbox::backlog(s.db(), ChannelType::Email).await.unwrap();
    assert_eq!((backlog.waiting, backlog.failing), (2, 2));
    for batch in s.batches().await {
        let Some(error) = batch.last_error else {
            continue;
        };
        assert!(error.contains("answered 550") || error.contains("answered 451"));
        assert_no_secret(&error);
    }

    // Tried again after a backoff, and never given up on.
    mail.state().refused.clear();
    assert_eq!(s.pass().await, 0);
    s.later(TimeDelta::seconds(31));
    assert_eq!(s.pass().await, 2);
}

/// The room was opened, but the answer was lost: the next attempt finds it
/// by its alias instead of opening a second.
#[tokio::test]
async fn a_room_whose_opening_was_not_recorded_is_found_again() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    assert_eq!(s.pass().await, 1);
    s.sql("UPDATE matrix_rooms SET room_id = NULL").await;
    s.raise(ada, 2).await;
    s.later(TimeDelta::seconds(10));
    assert_eq!(s.pass().await, 1);
    assert_eq!(hs.state().rooms.len(), 1);
    assert_eq!(hs.messages().len(), 2);
}

/// What a homeserver that never answers, answers nonsense, or redirects
/// comes to: a failure that says so, and a redirect is not followed with the
/// token.
#[tokio::test]
async fn a_homeserver_that_is_not_one_is_a_failure() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let elsewhere = format!("{}/_matrix/client/v3/elsewhere", hs.config().homeserver_url);
    for (answer, says) in [
        (
            ResponseTemplate::new(200).set_body_string("<html>"),
            "no user_id",
        ),
        (
            ResponseTemplate::new(200).set_body_string("x".repeat(70_000)),
            "too long",
        ),
        (
            ResponseTemplate::new(302).insert_header("location", elsewhere.as_str()),
            "302",
        ),
    ] {
        hs.state().failing = Some(answer);
        s.later(TimeDelta::hours(1));
        s.dispatcher.check_all(s.now).await;
        let error = s.channels.health(ChannelType::Matrix).error.unwrap();
        assert!(error.contains(says), "{error}");
    }
    let requests = hs.state().requests.clone();
    assert!(requests.iter().all(|r| r == "account/whoami"));
}

/// Two workers on the same outbox send each alert once.
#[tokio::test]
async fn two_workers_share_the_outbox() {
    let hs = Homeserver::start().await;
    let Some(s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    for _ in 0..8 {
        let user = common::listener(s.db()).await;
        let id = format!("@u{}:hs.test", user.id.simple());
        s.address(user.id, None, false, Some(&id)).await;
        s.raise(user.id, 1).await;
        s.raise(user.id, 2).await;
    }
    let other = Dispatcher::new(s.t.second_pool().await, s.channels.clone());
    let shutdown = CancellationToken::new();
    let (a, b) = tokio::join!(s.pass(), other.pass(s.now, &shutdown));
    // A worker that loses a race leaves the rest to the next pass.
    let rest = s.pass().await;
    assert_eq!(a + b.unwrap() + rest, 8);
    assert_eq!(hs.messages().len(), 8);
    assert_eq!(hs.state().rooms.len(), 8);
}
