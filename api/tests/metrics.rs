//! Request metrics are labelled by operation, never by path.
//!
//! Its own test binary, because the recorder is process-global.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::LazyLock;

use jiff::SignedDuration;
use kynos::http::StatusCode;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use sea_orm::ConnectionTrait;
use stacks_link::SecretKey;
use support::peers::{Beam, trusting};
use wiremock::ResponseTemplate;

/// The one recorder, which the tests here share: each looks for series the
/// others do not write.
static PROMETHEUS: LazyLock<PrometheusHandle> = LazyLock::new(|| {
    PrometheusBuilder::new()
        .install_recorder()
        .expect("the only recorder in this binary")
});

#[tokio::test]
async fn requests_are_counted_under_their_operation_id() {
    let prometheus = &*PROMETHEUS;
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();

    client
        .get("/healthz")
        .send()
        .await
        .assert_status(StatusCode::OK);
    client
        .get("/api/v1/no-such-thing/12345")
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let body = r#"{"link":"01981a3c-7b1e-7d24-9d5f-0a4c6c1b2e3f"}"#;
    let end = "/api/v1/peer/links/end";
    let request = || client.post(end).body("application/json", body);
    env.sign(request(), "POST", end, body.as_bytes())
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    request()
        .send()
        .await
        .assert_status(StatusCode::UNAUTHORIZED);

    let scraped = prometheus.render();
    for line in [
        "stacks_peer_up{peer=\"Den\"} 1",
        "stacks_peer_requests_accepted_total{peer=\"Den\"} 1",
        "stacks_peer_requests_refused_total{reason=\"malformed\"} 1",
        "stacks_peer_last_contact_timestamp_seconds{peer=\"Den\"} ",
        "stacks_peer_clock_difference_seconds{peer=\"Den\"} ",
    ] {
        assert!(scraped.contains(line), "{line} in {scraped}");
    }
    let series = |name: &str, operation: &str, status: &str| {
        scraped.lines().any(|line| {
            line.starts_with(name)
                && line.contains(&format!("operation=\"{operation}\""))
                && line.contains(&format!("status=\"{status}\""))
        })
    };
    assert!(
        series("stacks_http_requests_total", "getLiveness", "200"),
        "{scraped}"
    );
    assert!(
        series("stacks_http_request_duration_seconds", "getLiveness", "200"),
        "{scraped}"
    );
    // A URL no operation matched cannot mint a series of its own.
    assert!(
        series("stacks_http_requests_total", "unmatched", "404"),
        "{scraped}"
    );
    assert!(!scraped.contains("no-such-thing"), "{scraped}");
}

#[tokio::test]
async fn a_failed_check_is_counted_by_its_reason() {
    let prometheus = &*PROMETHEUS;
    let mut env = env!();
    let attic = Beam::silent("Attic").await;
    let mut config = trusting(&[&attic]);
    env.start_with(&config);
    let (imposter, _) = SecretKey::generate().unwrap();
    for (reason, answer) in [
        ("status", ResponseTemplate::new(502)),
        ("not_a_key", ResponseTemplate::new(200)),
        (
            "wrong_key",
            ResponseTemplate::new(200).set_body_json(imposter.public_key().document()),
        ),
    ] {
        attic.answer(answer).await;
        env.peers.check_all(&env.db.db).await;
        assert_check_failed(prometheus, reason);
    }
    config.beam_servers[0].server_address = Some("http://127.0.0.1:9".into());
    env.start_with(&config);
    env.peers.check_all(&env.db.db).await;
    assert_check_failed(prometheus, "unreachable");
}

fn assert_check_failed(prometheus: &PrometheusHandle, reason: &str) {
    let scraped = prometheus.render();
    let line =
        format!("stacks_peer_check_failures_total{{peer=\"Attic\",reason=\"{reason}\"}} 1\n");
    assert!(scraped.contains(&line), "{line} in {scraped}");
    assert!(scraped.contains("stacks_peer_up{peer=\"Attic\"} 0\n"));
}

#[tokio::test]
async fn a_refused_peer_request_is_counted_by_its_reason() {
    const END: &str = "/api/v1/peer/links/end";
    const BODY: &[u8] = br#"{"link":"01981a3c-7b1e-7d24-9d5f-0a4c6c1b2e3f"}"#;
    let prometheus = &*PROMETHEUS;
    let mut env = env!();
    let shed = Beam::start("Shed").await;
    let stranger = Beam::silent("Stranger").await;
    let silent = Beam::silent("Loft").await;
    let now = SignedDuration::ZERO;
    let late = SignedDuration::from_mins(10);
    let unlinked = env.client();
    env.start_with(&trusting(&[&shed, &silent]));
    let client = env.client();
    let own = env.fingerprint();
    let other = stranger.key.fingerprint();

    for (reason, client, beam, target, body, receiver, ago) in [
        ("not_configured", &unlinked, &shed, END, BODY, &own, now),
        ("key_unavailable", &client, &silent, END, BODY, &own, now),
        ("unknown_peer", &client, &stranger, END, BODY, &own, now),
        ("wrong_receiver", &client, &shed, END, BODY, &other, now),
        ("clock", &client, &shed, END, BODY, &own, late),
        ("clock", &client, &shed, END, BODY, &own, -late),
        ("invalid_signature", &client, &shed, "/", BODY, &own, now),
        ("body_mismatch", &client, &shed, END, b"{}", &own, now),
    ] {
        let request = client.post(END).body("application/json", BODY);
        let before = refused(prometheus, reason);
        beam.sign(request, ("POST", target), body, receiver, ago)
            .send()
            .await;
        assert_eq!(refused(prometheus, reason), before + 1, "{reason}");
    }

    let headers = shed
        .key
        .sign_request(
            stacks_link::RequestHead {
                method: &kynos::http::Method::POST,
                uri: &END.parse().unwrap(),
            },
            BODY,
            &own,
            jiff::Timestamp::now(),
        )
        .unwrap();
    let same = || {
        let request = client.post(END).body("application/json", BODY);
        headers.iter().fold(request, |request, (name, value)| {
            request.header(name.as_str(), value.to_str().unwrap())
        })
    };
    same().send().await.assert_status(StatusCode::NO_CONTENT);
    same().send().await;
    assert_eq!(refused(prometheus, "replayed"), 1);

    env.db
        .db
        .execute_unprepared("DROP TABLE peer_nonces")
        .await
        .unwrap();
    same().send().await;
    assert_eq!(refused(prometheus, "nonce_store"), 1);
}

/// How many peer requests were refused for `reason`.
fn refused(prometheus: &PrometheusHandle, reason: &str) -> u64 {
    let series = format!("stacks_peer_requests_refused_total{{reason=\"{reason}\"}} ");
    let scraped = prometheus.render();
    let count = scraped.lines().find_map(|line| line.strip_prefix(&series));
    count.map_or(0, |count| count.parse().unwrap())
}
