//! Going over an import's plan, and adopting or discarding it.

use api::catalog::Status;
use api::imports::{ImportEffect, ImportField, ImportSide};
use serde_json::Value;
use stacks_core::library::EntryPatch;
use stacks_core::patch::Patch;

use super::{env, *};

/// The caller's requests about one import.
pub struct About<'a> {
    client: &'a TestClient<App>,
    user: &'a TestUser,
    uri: String,
}

impl<'a> About<'a> {
    pub fn new(client: &'a TestClient<App>, user: &'a TestUser, id: Uuid) -> Self {
        let uri = format!("/api/v1/imports/{id}");
        Self { client, user, uri }
    }

    pub fn match_row(&self, row: i32, title: &str) -> TestRequest<'a, App> {
        self.client
            .patch(&format!("{}/items/{row}", self.uri))
            .session(self.user)
            .json(&json!({ "title": title }))
    }

    pub fn decide(&self, decision: Value) -> TestRequest<'a, App> {
        self.client
            .patch(&format!("{}/items", self.uri))
            .session(self.user)
            .json(&decision)
    }

    pub fn acknowledge(&self) -> TestRequest<'a, App> {
        self.client
            .patch(&format!("{}/findings", self.uri))
            .session(self.user)
            .json(&json!({}))
    }

    pub fn adopt(&self) -> TestRequest<'a, App> {
        self.client
            .post(&format!("{}/adoptions", self.uri))
            .session(self.user)
    }

    pub fn discard(&self) -> TestRequest<'a, App> {
        self.client.delete(&self.uri).session(self.user)
    }
}

pub async fn accepted(request: TestRequest<'_, App>) -> ImportDetail {
    request.send().await.assert_status(StatusCode::OK).json()
}

pub async fn refused(request: TestRequest<'_, App>, status: StatusCode, problem: &str) {
    request
        .send()
        .await
        .assert_status(status)
        .assert_problem_type(&support::problem(problem));
}

/// Drive the responses only the operations on a plan have a request for, on
/// an import of `user`'s with a matched and an unmatched row.
pub async fn cover(env: &Env, client: &TestClient<App>, user: &TestUser, id: Uuid) {
    const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
    const CONFLICT: StatusCode = StatusCode::CONFLICT;
    let eve = env.user(Role::User).await;
    let set_aside = || json!({ "action": "set_aside" });
    let theirs = About::new(client, &eve, id);
    for request in [
        theirs.match_row(1, FIGHT_CLUB),
        theirs.decide(set_aside()),
        theirs.acknowledge(),
        theirs.adopt(),
        theirs.discard(),
    ] {
        refused(request, NOT_FOUND, "import-not-found").await;
    }

    let mine = About::new(client, user, id);
    refused(mine.adopt(), CONFLICT, "import-not-adoptable").await;
    refused(
        mine.match_row(2, "tmdb:movie:999999"),
        NOT_FOUND,
        "title-not-found",
    )
    .await;
    refused(
        mine.match_row(9, FIGHT_CLUB),
        NOT_FOUND,
        "import-item-not-found",
    )
    .await;
    let missing = json!({ "action": "set_aside", "rows": [9] });
    refused(mine.decide(missing), NOT_FOUND, "import-item-not-found").await;
    let untitled = json!({ "action": "use", "rows": [2], "side": "file" });
    refused(
        mine.decide(untitled),
        CONFLICT,
        "import-item-not-resolvable",
    )
    .await;
    // A decision is exactly one action, with what it needs.
    for body in [
        json!({ "action": "use" }),
        json!({ "action": "set_aside", "side": "file" }),
        json!({ "action": "forget" }),
        json!({ "rows": [1] }),
    ] {
        let answer = mine.decide(body).send().await;
        answer.assert_status(StatusCode::UNPROCESSABLE_ENTITY);
    }
    accepted(mine.acknowledge()).await;
    accepted(mine.decide(set_aside())).await;
    accepted(mine.match_row(1, FIGHT_CLUB)).await;
    let adopted = accepted(mine.adopt()).await;
    assert_eq!(adopted.import.status, ImportStatus::Adopted);
    for request in [
        mine.match_row(1, FIGHT_CLUB),
        mine.decide(set_aside()),
        mine.acknowledge(),
        mine.discard(),
    ] {
        refused(request, CONFLICT, "import-closed").await;
    }
    let file = Some(("f", b"[]".as_slice()));
    let other: Import = upload(client, user, &[("source", "mal_json")], file)
        .send()
        .await
        .json();
    let gone = About::new(client, user, other.id).discard().send().await;
    gone.assert_status(StatusCode::NO_CONTENT);
    client.assert_conformance();
}

/// Ada has Fight Club paused, with notes; her file says it is completed.
#[tokio::test]
async fn a_plan_is_gone_over_and_adopted() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    env.metadata.set_missing("tmdb:movie:999999");
    let db = &env.db.db;
    let film = stacks_core::media::MediaService::new(db.clone(), Arc::new(env.metadata.clone()))
        .ensure_in_catalog(&support::metadata::id(FIGHT_CLUB))
        .await
        .unwrap();
    let library = LibraryService::new(db.clone());
    let paused = EntryPatch {
        status: Some(stacks_core::entity::enums::EntryStatus::Paused),
        notes: Patch::Value("mine".into()),
        ..Default::default()
    };
    library.upsert(ada.id(), film.id, paused).await.unwrap();

    let queued: Import = upload(
        &client,
        &ada,
        &[("source", "tmdb_json")],
        Some(("f", TMDB_EXPORT.as_bytes())),
    )
    .send()
    .await
    .json();
    work(&env).await;
    let about = About::new(&client, &ada, queued.id);

    // Going back to the rule is a decision that changes nothing here, and
    // answers with the plan as it is.
    let planned = accepted(about.decide(json!({ "action": "reset" }))).await;
    assert_eq!(planned.readiness.undecided, [2]);
    assert!(!planned.readiness.ready);
    let plan = planned.items[0].plan.clone().expect("a plan");
    assert_eq!((plan.effect, plan.plays), (ImportEffect::Changed, 1));
    let held = plan.library.expect("it is in the library");
    assert_eq!(held.status, Some(Status::Paused));
    assert_eq!(plan.file.status, Some(Status::Completed));
    assert_eq!(
        (plan.result.status, plan.result.score, plan.result.notes),
        (Some(Status::Paused), Some(90), Some("mine".into())),
        "the library wins, and the file fills what is empty"
    );
    let status = plan.fields.iter().find(|f| f.field == ImportField::Status);
    let status = status.expect("they differ on it");
    assert_eq!((status.using, status.conflict), (ImportSide::Library, true));

    // The status goes the file's way, and the choice is there on the next
    // read. The row nothing matched is matched to another title.
    let choice = json!({ "action": "use", "side": "file", "rows": [1], "fields": ["status"] });
    accepted(about.decide(choice)).await;
    let ready = accepted(about.match_row(2, BREAKING_BAD)).await;
    assert!(ready.readiness.ready);
    assert_eq!(ready.items[1].match_method, Some(MatchMethod::Hand));
    let result = &ready.items[0].plan.as_ref().unwrap().result;
    assert_eq!(result.status, Some(Status::Completed));
    // Both rows on one title have to be told apart first.
    let same = accepted(about.match_row(2, FIGHT_CLUB)).await;
    assert_eq!(same.readiness.same_title, [[1, 2]]);
    accepted(about.match_row(2, BREAKING_BAD)).await;

    // Ada changes the entry meanwhile: nothing is applied, and the plan is
    // shown again.
    let rewritten = EntryPatch {
        notes: Patch::Value("new".into()),
        ..Default::default()
    };
    library.patch(ada.id(), film.id, rewritten).await.unwrap();
    refused(about.adopt(), StatusCode::CONFLICT, "import-plan-outdated").await;
    assert_eq!(library.all(ada.id()).await.unwrap().len(), 1);
    let adopted = accepted(about.adopt()).await;
    let first = &adopted.items[0];
    assert!(first.plan.as_ref().is_some_and(|p| p.refreshed));
    assert_eq!(first.outcome, ImportOutcome::Applied);
    let state = first.title.as_ref().and_then(|t| t.library.as_ref());
    let state = state.expect("in the library");
    assert_eq!((state.status, state.score), (Status::Completed, Some(90)));
    assert_eq!(library.all(ada.id()).await.unwrap().len(), 2);
    assert!(adopted.import.completed_at.is_some());
    // Twice is once.
    assert_eq!(accepted(about.adopt()).await, adopted);
    client.assert_conformance();
}

#[tokio::test]
async fn a_discarded_import_leaves_no_trace_in_the_library() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    let queued: Import = upload(
        &client,
        &ada,
        &[("source", "tmdb_json")],
        Some(("f", br#"[{"tmdb_id": 550, "media_type": "movie"}]"#)),
    )
    .send()
    .await
    .json();
    work(&env).await;
    let about = About::new(&client, &ada, queued.id);
    for _ in 0..2 {
        let answer = about.discard().send().await;
        answer.assert_status(StatusCode::NO_CONTENT);
    }
    refused(about.adopt(), StatusCode::CONFLICT, "import-not-adoptable").await;
    let library = LibraryService::new(env.db.db.clone());
    assert!(library.all(ada.id()).await.unwrap().is_empty());
    let listed: Page<Import> = client
        .get("/api/v1/imports")
        .session(&ada)
        .send()
        .await
        .json();
    assert_eq!(listed.items[0].status, ImportStatus::Discarded);
    client.assert_conformance();
}
