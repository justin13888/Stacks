//! A title's cast, crew and companies, from the provider's replies to the
//! catalog snapshot that outlives them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use stacks_core::media::credits::{CreditedPerson, Credits};
use stacks_core::media::provider::RetrySettings;
use stacks_core::media::{
    CameoProvider, MediaId, MediaKind, MediaService, MetadataProvider, Provider, ProviderSettings,
    catalog,
};
use wiremock::matchers::{any, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Both providers on `server`, which tells them apart by path.
fn adapter(server: &MockServer) -> CameoProvider {
    let settings = ProviderSettings {
        retry: RetrySettings {
            max_retries: 0,
            ..ProviderSettings::default().retry
        },
        background_patience: Duration::from_millis(500),
        tmdb_base_url: Some(server.uri()),
        anilist_base_url: Some(format!("{}/graphql", server.uri())),
        ..ProviderSettings::default()
    };
    CameoProvider::new("0123456789abcdef0123456789abcdef", &settings).expect("adapter builds")
}

async fn reply(server: &MockServer, at: &str, body: Value) {
    Mock::given(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn movie() -> MediaId {
    MediaId::new(Provider::Tmdb, MediaKind::Movie, 550)
}

/// TMDB's details of [`movie`].
async fn movie_details(server: &MockServer) {
    let body = json!({
        "id": 550, "title": "Fight Club", "status": "Released",
        "production_companies": [
            {"id": 508, "name": "Regency Enterprises"},
            {"id": 711, "name": "Fox 2000 Pictures"},
            {"id": 712, "name": "Fox 2000 Pictures"}
        ]
    });
    reply(server, "/3/movie/550", body).await;
}

/// TMDB's credits of [`movie`].
async fn movie_credits(server: &MockServer) {
    let body = json!({
        "id": 550,
        "cast": [
            {"id": 819, "name": "Edward Norton", "character": "Narrator", "order": 0,
             "profile_path": "/norton.jpg"},
            {"id": 287, "name": "Brad Pitt", "character": "Tyler Durden", "order": 1}
        ],
        "crew": [
            {"id": 1, "name": "A Grip", "job": "Grip", "department": "Crew"},
            {"id": 2, "name": "Art Linson", "job": "Producer", "department": "Production"},
            {"id": 7467, "name": "David Fincher", "job": "Director", "department": "Directing"}
        ]
    });
    reply(server, "/3/movie/550/credits", body).await;
}

/// `(name, roles)` of each person.
fn named(people: &[CreditedPerson]) -> Vec<(&str, Vec<&str>)> {
    people
        .iter()
        .map(|p| {
            let roles = p.roles.iter().map(String::as_str).collect();
            (p.name.as_str(), roles)
        })
        .collect()
}

fn assert_fight_club(credits: &Credits) {
    assert_eq!(
        named(&credits.cast),
        [
            ("Edward Norton", vec!["Narrator"]),
            ("Brad Pitt", vec!["Tyler Durden"]),
        ]
    );
    let photo = credits.cast[0].photo_url.as_deref().expect("a photo");
    assert!(photo.ends_with("/norton.jpg"), "{photo}");
    assert_eq!(credits.cast[1].photo_url, None);
    // The director leads whatever TMDB's order, and the grip is left out.
    assert_eq!(
        named(&credits.crew),
        [
            ("David Fincher", vec!["Director"]),
            ("Art Linson", vec!["Producer"]),
        ]
    );
}

#[tokio::test]
async fn a_tmdb_show_leads_with_its_creators_and_bounds_each_job() {
    let server = MockServer::start().await;
    let details = json!({
        "id": 1396, "name": "Breaking Bad", "status": "Ended", "seasons": [],
        "created_by": [{"id": 66633, "name": "Vince Gilligan"}],
        "production_companies": [{"id": 11073, "name": "Sony Pictures Television"}]
    });
    reply(&server, "/3/tv/1396", details).await;
    let directors: Vec<Value> = (1..=9)
        .map(|n| json!({"id": n, "name": format!("Director {n}"), "jobs": [{"job": "Director"}]}))
        .chain([
            json!({"id": 66633, "name": "Vince Gilligan", "jobs": [{"job": "Executive Producer"}]}),
        ])
        .collect();
    let credits = json!({
        "id": 1396,
        "cast": [{"id": 17419, "name": "Bryan Cranston", "order": 0,
                  "roles": [{"character": "Walter White"}, {"character": "Heisenberg"}]}],
        "crew": directors
    });
    reply(&server, "/3/tv/1396/aggregate_credits", credits).await;

    let id = MediaId::new(Provider::Tmdb, MediaKind::Show, 1396);
    let title = adapter(&server).details(&id).await.expect("answers");
    assert_eq!(title.detail.companies, ["Sony Pictures Television"]);
    let credits = title.snapshot.credits.expect("credits");
    assert_eq!(
        named(&credits.cast),
        [("Bryan Cranston", vec!["Walter White", "Heisenberg"])]
    );
    assert_eq!(
        named(&credits.crew),
        [
            ("Vince Gilligan", vec!["Creator", "Executive Producer"]),
            ("Director 1", vec!["Director"]),
            ("Director 2", vec!["Director"]),
            ("Director 3", vec!["Director"]),
        ]
    );
}

#[tokio::test]
async fn anilist_credits_come_with_the_extras_in_one_request() {
    let server = MockServer::start().await;
    // One reply serves cameo's detail query and Stacks' extras query. It says
    // more pages follow, which nothing asks for.
    let actor = |id: i64, name: &str| json!({"id": id, "name": {"full": name}, "image": null});
    let body = json!({ "data": { "Media": {
        "id": 154587, "idMal": 52991, "format": "TV", "status": "FINISHED", "episodes": 28,
        "title": {"romaji": "Sousou no Frieren", "english": "Frieren", "native": null},
        "studios": {"nodes": [{"name": "MADHOUSE"}]},
        "characters": { "pageInfo": {"hasNextPage": true}, "edges": [
            {"node": {"name": {"full": "Frieren"}}, "voiceActors": [actor(1, "Atsumi Tanezaki")]},
            {"node": {"name": {"full": "A Bird"}}, "voiceActors": []},
            {"node": {"name": {"full": "Mimic"}}, "voiceActors": [actor(1, "Atsumi Tanezaki")]}
        ]},
        "staff": { "pageInfo": {"hasNextPage": true}, "edges": [
            {"role": "Director", "node": {"id": 3, "name": {"full": "Keiichirou Saitou"},
             "image": {"large": "https://s4.anilist.co/saitou.jpg"}}}
        ]}
    }}});
    reply(&server, "/graphql", body).await;

    let id = MediaId::new(Provider::AniList, MediaKind::Show, 154587);
    let title = adapter(&server).details(&id).await.expect("answers");
    assert_eq!(title.detail.companies, ["MADHOUSE"]);
    let credits = title.snapshot.credits.expect("credits");
    assert_eq!(
        named(&credits.cast),
        [("Atsumi Tanezaki", vec!["Frieren", "Mimic"])]
    );
    assert_eq!(
        named(&credits.crew),
        [("Keiichirou Saitou", vec!["Director"])]
    );
    assert_eq!(
        credits.crew[0].photo_url.as_deref(),
        Some("https://s4.anilist.co/saitou.jpg")
    );
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 2, "cameo's details and Stacks' extras");
    // The mock answers with credits whatever is asked, so check the asking.
    let queries: Vec<String> = requests
        .iter()
        .map(|r| r.body_json::<Value>().expect("JSON")["query"].to_string())
        .collect();
    let extras = queries
        .iter()
        .find(|q| q.contains("StacksMediaExtras"))
        .expect("the extras query");
    for selection in [
        "characters(page: 1, perPage: 25, sort: [ROLE, RELEVANCE, ID]) { edges { \
         node { name { full } } \
         voiceActors(language: JAPANESE, sort: [RELEVANCE, ID]) { \
         id name { full } image { large } } } }",
        "staff(page: 1, perPage: 25, sort: [RELEVANCE, ID]) { edges { \
         role node { id name { full } image { large } } } }",
    ] {
        assert!(extras.contains(selection), "{selection} not in {extras}");
    }
}

/// A person gets the title without its credits; a job told to be patient
/// comes back for them.
#[tokio::test]
async fn failing_credits_do_not_fail_the_title() {
    let server = MockServer::start().await;
    movie_details(&server).await;
    Mock::given(path("/3/movie/550/credits"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "60"))
        .mount(&server)
        .await;
    let title = adapter(&server)
        .details(&movie())
        .await
        .expect("the title survives");
    assert_eq!(title.snapshot.credits, None);
    let job = adapter(&server).background().expect("a background handle");
    let err = job.details(&movie()).await.expect_err("incomplete");
    assert_eq!(
        (err.class(), err.operation.as_str()),
        ("rate_limited", "credits")
    );
}

#[tokio::test]
async fn stored_credits_outlive_the_provider() {
    let t = test_db!();
    let user = common::user(&t.db).await;
    let server = MockServer::start().await;
    movie_details(&server).await;
    movie_credits(&server).await;
    let service = MediaService::new(t.db.clone(), Arc::new(adapter(&server)));
    service.ensure_in_catalog(&movie()).await.expect("tracked");
    let live = service.get_detail(user.id, &movie()).await.expect("live");
    assert!(!live.freshness.stale);
    assert_fight_club(&live.credits);
    let companies = ["Regency Enterprises", "Fox 2000 Pictures"];
    assert_eq!(live.companies, companies);

    // Only the credits fail: the live title still has the stored ones, and
    // refreshing the snapshot without them keeps them.
    server.reset().await;
    movie_details(&server).await;
    let partial = service.get_detail(user.id, &movie()).await.expect("live");
    assert!(!partial.freshness.stale);
    assert_fight_club(&partial.credits);

    // TMDB is down altogether.
    server.reset().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let stale = service.get_detail(user.id, &movie()).await.expect("stale");
    assert!(stale.freshness.stale);
    assert_fight_club(&stale.credits);
    assert_eq!(stale.companies, companies);
}

/// A title stored before credits were kept has none, and unreadable ones do
/// not take the title down.
#[tokio::test]
async fn a_snapshot_without_usable_credits_still_reads() {
    let t = test_db!();
    let row = common::movie(&t.db, 550).await;
    assert_eq!(row.credits, None);
    assert_eq!(Credits::from_snapshot(&row), None);
    let mut row = catalog::find_by_ref(&t.db, &movie())
        .await
        .unwrap()
        .unwrap();
    row.credits = Some(json!({"cast": "everyone"}));
    assert_eq!(Credits::from_snapshot(&row), None);
}
