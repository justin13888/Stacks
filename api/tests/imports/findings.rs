//! The parts of a file an import did not keep, and the rows it refuses to
//! guess about.

use api::imports::{FindingCounts, FindingGroup, ImportFinding};

use super::{env, *};

async fn list(
    client: &TestClient<App>,
    user: &TestUser,
    id: Uuid,
    query: &str,
) -> Page<ImportFinding> {
    client
        .get(&format!("/api/v1/imports/{id}/findings{query}"))
        .session(user)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json()
}

/// Drive the responses only `listImportFindings` has a request for, on an
/// import of `user`'s.
pub async fn cover(env: &Env, client: &TestClient<App>, user: &TestUser, id: Uuid) {
    assert!(list(client, user, id, "").await.items.is_empty());
    let eve = env.user(Role::User).await;
    client
        .get(&format!("/api/v1/imports/{id}/findings"))
        .session(&eve)
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND)
        .assert_problem_type(&support::problem("import-not-found"));
    client.assert_conformance();
}

#[tokio::test]
async fn what_a_file_says_and_stacks_does_not_keep_is_listed() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    let file = br#"[
        {"tmdb_id": 550, "title": "Fight Club", "media_type": "movie", "rating": 11},
        {"tmdb_id": 1396, "title": "Breaking Bad", "media_type": "tv", "status": "Shelved"}
    ]"#;
    let source = [("source", "tmdb_json")];
    let queued: Import = upload(&client, &ada, &source, Some(("f", file)))
        .send()
        .await
        .assert_status(StatusCode::ACCEPTED)
        .json();
    // The upload's own answer says how much there is to look at.
    let counts = FindingCounts {
        no_place: 0,
        unexpected: 2,
    };
    assert_eq!(queued.findings, Some(counts));

    let first = list(&client, &ada, queued.id, "?limit=1").await;
    let rating = ImportFinding {
        number: 1,
        group: FindingGroup::Unexpected,
        row: Some(1),
        path: "$[0].rating".into(),
        value: "11".into(),
        reason: Some("not a rating from 0 to 10 in tenths".into()),
        acknowledged: false,
    };
    assert_eq!(first.items, [rating]);
    let next = first.next_cursor.expect("a second page");
    let query = format!("?limit=1&group=unexpected&cursor={next}");
    let second = list(&client, &ada, queued.id, &query).await;
    assert_eq!(second.items[0].path, "$[1].status");
    assert_eq!(second.next_cursor, None);
    let none = list(&client, &ada, queued.id, "?group=no_place").await;
    assert!(none.items.is_empty());
    let row = list(&client, &ada, queued.id, "?row=2").await;
    assert_eq!(row.items, second.items);
    client
        .get(&format!(
            "/api/v1/imports/{}/findings?cursor=AAAA",
            queued.id
        ))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::BAD_REQUEST)
        .assert_problem_type(&support::problem("invalid-cursor"));

    // The row Stacks would have to make a status up for fails, and no title
    // chosen by hand settles it.
    work(&env).await;
    let done: ImportDetail = client
        .get(&format!("/api/v1/imports/{}", queued.id))
        .session(&ada)
        .send()
        .await
        .json();
    assert_eq!(done.import.findings, Some(counts));
    let one_each = Some(FindingCounts {
        no_place: 0,
        unexpected: 1,
    });
    assert!(done.items.iter().all(|i| i.findings == one_each));
    assert_eq!(done.items[0].outcome, ImportOutcome::Matched);
    assert_eq!(done.items[1].outcome, ImportOutcome::Failed);
    assert!(done.items[1].error.as_deref().unwrap().contains("Shelved"));
    client
        .patch(&format!("/api/v1/imports/{}/items/2", queued.id))
        .session(&ada)
        .json(&json!({ "title": BREAKING_BAD }))
        .send()
        .await
        .assert_status(StatusCode::CONFLICT)
        .assert_problem_type(&support::problem("import-item-not-resolvable"));

    // Both wait to be acknowledged, one at a time or all at once.
    assert_eq!(done.readiness.unacknowledged, 2);
    let acknowledge = |body: serde_json::Value| {
        let uri = format!("/api/v1/imports/{}/findings", queued.id);
        client.patch(&uri).session(&ada).json(&body)
    };
    let one: ImportDetail = acknowledge(json!({ "numbers": [2] })).send().await.json();
    assert_eq!(one.readiness.unacknowledged, 1);
    let seen = list(&client, &ada, queued.id, "").await.items;
    assert_eq!(
        seen.iter().map(|f| f.acknowledged).collect::<Vec<_>>(),
        [false, true]
    );
    acknowledge(json!({ "numbers": [3] }))
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND)
        .assert_problem_type(&support::problem("import-finding-not-found"));
    let all: ImportDetail = acknowledge(json!({})).send().await.json();
    assert_eq!(all.readiness.unacknowledged, 0);

    // A MAL list lists what it has no place for apart.
    let file = br#"{"data": [{"node": {"id": 1, "mean": 8.75}}], "paging": {}}"#;
    let mal: Import = upload(&client, &ada, &[("source", "mal_json")], Some(("f", file)))
        .send()
        .await
        .json();
    let found = list(&client, &ada, mal.id, "?group=no_place").await;
    assert_eq!(found.items[0].path, "$.data[0].node.mean");
    assert_eq!(found.items[0].reason, None);

    // An import read before findings were kept says so, and lists none.
    env.db
        .db
        .execute_unprepared(
            "UPDATE imports SET findings = NULL, no_place_count = NULL, unexpected_count = NULL",
        )
        .await
        .unwrap();
    assert!(list(&client, &ada, mal.id, "").await.items.is_empty());
    let old: ImportDetail = client
        .get(&format!("/api/v1/imports/{}", queued.id))
        .session(&ada)
        .send()
        .await
        .json();
    assert!(old.items.iter().all(|i| i.findings.is_none()));
    let all: Page<Import> = client
        .get("/api/v1/imports")
        .session(&ada)
        .send()
        .await
        .json();
    assert!(all.items.iter().all(|i| i.findings.is_none()));
    client.assert_conformance();
}

#[tokio::test]
async fn a_file_that_is_not_the_whole_list_is_refused_with_the_reason() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    for (source, file, why) in [
        (
            "mal_json",
            r#"{"data": [], "paging": {"next": "https://api.example.test/?offset=10"}}"#,
            "another page",
        ),
        (
            "tmdb_json",
            r#"{"page": 1, "total_pages": 3, "results": []}"#,
            "page 2 of a list of 3 pages is missing",
        ),
        (
            "mal_xml",
            "<myanimelist><manga></manga></myanimelist>",
            "manga list",
        ),
    ] {
        let refused = upload(
            &client,
            &ada,
            &[("source", source)],
            Some(("f", file.as_bytes())),
        )
        .send()
        .await;
        refused
            .assert_status(StatusCode::UNPROCESSABLE_ENTITY)
            .assert_problem_type(&support::problem("unreadable-import"));
        let problem: serde_json::Value = refused.json();
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(why), "{detail}");
    }
    client.assert_conformance();
}
