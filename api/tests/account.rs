//! The caller's account: profile and preferences.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use api::account::{Theme, User};
use kynos::http::StatusCode;
use serde_json::json;
use stacks_core::entity::enums::Role;
use support::Credentials;

#[tokio::test]
async fn the_profile_reads_and_merges() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;

    let me: User = client
        .get("/api/v1/me")
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(me.id, ada.id());
    assert_eq!(me.preferences.theme, Theme::System);

    // Merge semantics: members left out are untouched.
    let renamed: User = client
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({ "display_name": "Ada", "preferences": { "theme": "dark" } }))
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(renamed.display_name, "Ada");
    assert_eq!(renamed.preferences.theme, Theme::Dark);
    let themed: User = client
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({ "preferences": { "title_language": "romaji" } }))
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(themed.display_name, "Ada");
    assert_eq!(themed.preferences.theme, Theme::Dark);
    assert_eq!(
        themed.preferences.title_language,
        api::account::TitleLanguage::Romaji
    );
    let unchanged: User = client
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({}))
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(unchanged.display_name, "Ada");

    // A blank name is refused; so is a value no preference has.
    client
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({ "display_name": "   " }))
        .send()
        .await
        .assert_status(StatusCode::UNPROCESSABLE_ENTITY)
        .assert_problem_type(&support::problem("invalid-display-name"));
    client
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({ "preferences": { "theme": "neon" } }))
        .send()
        .await
        .assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    // Malformed JSON is the client's mistake, never a 500.
    client
        .patch("/api/v1/me")
        .session(&ada)
        .body("application/json", "{\"display_name\":")
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    client
        .patch("/api/v1/me")
        .session(&ada)
        .body("text/plain", "display_name=Ada")
        .send()
        .await
        .assert_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);

    client.assert_conformance();
}

#[tokio::test]
async fn a_failing_database_is_a_500_that_says_nothing_more() {
    let env = env!();
    let ada = env.user(Role::User).await;

    let degraded = env.degraded_client().await;
    let failed = degraded
        .patch("/api/v1/me")
        .session(&ada)
        .json(&json!({ "display_name": "Ada Lovelace" }))
        .send()
        .await;
    failed
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR)
        .assert_problem_type(&support::problem("internal"));
    assert!(!failed.text().contains("permission denied"));
    degraded.assert_conformance();

    support::sweep::sweep(&env, "account").await;
    env.assert_covered("account");
}
