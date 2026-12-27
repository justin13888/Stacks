//! The caller's notification settings, and the administrator's view of
//! whether notifications are getting out.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use api::admin::{ChannelState, NotificationDelivery};
use api::notifications::{
    NoAddressReason, NotificationChannel, NotificationChannelKind, NotificationSettings,
};
use kynos::http::StatusCode;
use sea_orm::ConnectionTrait;
use serde_json::json;
use stacks_core::entity::enums::{ChannelType, Role};
use stacks_core::media::Provider;
use stacks_core::media::id::EpisodeId;
use stacks_core::notifications::{Dispatcher, NotificationEvent, outbox};
use support::Credentials;
use tokio_util::sync::CancellationToken;

const SETTINGS: &str = "/api/v1/notification-settings";
const DELIVERY: &str = "/api/v1/admin/notification-delivery";

#[tokio::test]
async fn settings_show_the_administrators_channels_and_switch_events() {
    let mut env = env!();
    let ada = env.user(Role::User).await;

    // Neither channel configured: the settings say so.
    let client = env.client();
    let read: NotificationSettings = client
        .get(SETTINGS)
        .bearer(&ada.read)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert!(read.channels.is_empty());
    assert!(!read.events.new_episode && !read.events.import_completed);
    client.assert_conformance();

    env.channels = support::channels();
    let client = env.client();
    let read = async || -> NotificationSettings {
        client
            .get(SETTINGS)
            .session(&ada)
            .send()
            .await
            .assert_status(StatusCode::OK)
            .json()
    };
    let email = |address, no_address| NotificationChannel {
        channel: NotificationChannelKind::Email,
        address,
        no_address,
    };
    assert_eq!(
        read().await.channels,
        [
            NotificationChannel {
                channel: NotificationChannelKind::Matrix,
                address: None,
                no_address: Some(NoAddressReason::Missing),
            },
            email(ada.user.email.clone(), None),
        ]
    );
    env.db
        .db
        .execute_unprepared("UPDATE users SET email_verified = false, matrix_id = '@ada:hs.test'")
        .await
        .unwrap();
    let changed = read().await.channels;
    assert_eq!(changed[0].address.as_deref(), Some("@ada:hs.test"));
    assert_eq!(changed[1], email(None, Some(NoAddressReason::Unverified)));

    // One event at a time; what is left out stays.
    let switch = async |events: serde_json::Value| -> NotificationSettings {
        client
            .patch(SETTINGS)
            .bearer(&ada.write)
            .json(&json!({ "events": events }))
            .send()
            .await
            .assert_status(StatusCode::OK)
            .json()
    };
    assert!(
        switch(json!({ "new_episode": true }))
            .await
            .events
            .new_episode
    );
    let both = switch(json!({ "import_completed": true })).await.events;
    assert!(both.new_episode && both.import_completed);
    let one = switch(json!({ "new_episode": false })).await.events;
    assert!(!one.new_episode && one.import_completed);
    assert_eq!(read().await.events, one);

    // An address is the identity provider's to give, never the caller's.
    client
        .patch(SETTINGS)
        .session(&ada)
        .json(&json!({ "channels": [{ "channel": "email", "address": "eve@example.test" }] }))
        .send()
        .await
        .assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    client.assert_conformance();

    support::sweep::sweep(&env, "notifications").await;
    env.assert_covered("notifications");
}

#[tokio::test]
async fn administrators_see_a_channel_that_is_down_and_what_waits_for_it() {
    let mut env = env!();
    let root = env.user(Role::Admin).await;
    let read = async |env: &support::Env| {
        let client = env.client();
        let response = client.get(DELIVERY).session(&root).send().await;
        response.assert_status(StatusCode::OK);
        assert!(!response.text().contains("hush"));
        client.assert_conformance();
        response.json::<NotificationDelivery>().channels
    };
    assert!(read(&env).await.is_empty(), "none is configured");

    env.channels = support::channels();
    let unchecked = read(&env).await;
    assert_eq!(unchecked.len(), 2);
    assert!(unchecked.iter().all(|c| c.state == ChannelState::Unchecked));

    let ada = env.user(Role::User).await;
    let db = &env.db.db;
    env.db
        .db
        .execute_unprepared(&format!(
            "INSERT INTO notification_preferences (user_id, event_type, enabled) \
             VALUES ('{}', 'new_episode', true)",
            ada.id()
        ))
        .await
        .unwrap();
    let event = NotificationEvent::NewEpisode {
        title: "A Show".into(),
        episode: EpisodeId::new(Provider::Tmdb, 1, 1, 1),
    };
    outbox::enqueue(db, &[ChannelType::Email], &[ada.id()], &event)
        .await
        .unwrap();
    let dispatcher = Dispatcher::new(db.clone(), env.channels.clone());
    let now = chrono::Utc::now();
    dispatcher.check_all(now).await;
    dispatcher
        .pass(now, &CancellationToken::new())
        .await
        .unwrap();
    let [matrix, email] = read(&env).await.try_into().unwrap();
    assert_eq!(matrix.channel, NotificationChannelKind::Matrix);
    assert_eq!((matrix.state, matrix.waiting), (ChannelState::Down, 0));
    assert_eq!((email.state, email.waiting), (ChannelState::Down, 1));
    assert!(email.error.is_some() && email.checked_at.is_some());
    assert!(email.oldest_waiting_at.is_some());
    assert_eq!(email.failing, 0, "nothing was tried while it is down");
}
