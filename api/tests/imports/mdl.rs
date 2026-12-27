//! A pasted MyDramaList list over HTTP: its lists that are no status here,
//! and the titles it calls completed with nothing watched.

use api::imports::{ImportEffect, ImportEpisodeNote, ImportList, ImportListChoice, ImportListRows};

use super::plans::{About, accepted, refused};
use super::{env, *};

const LIST: &str = "#\tTitle\tStatus\tCountry\tYear\tType\tScore\tProgress\tNotes
1
Quiet Harbour
\tCompleted \tSouth Korea \t2008 \tDrama
9.5

0/16

2
Quiet Harbour
\tCompleted \tSouth Korea \t2008 \tDrama
9.5

0/16

3
Someone Else's Kite
\tNot Interested \tJapan \t2018 \tMovie
0.0

0/1

MyDramaList
© Copyright 2026. All rights reserved.
";

#[tokio::test]
async fn a_pasted_list_asks_what_its_own_lists_become() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    let source = [("source", "mdl_paste")];
    let cut = LIST.split("MyDramaList").next().unwrap();
    upload(&client, &ada, &source, Some(("f", cut.as_bytes())))
        .send()
        .await
        .assert_status(StatusCode::UNPROCESSABLE_ENTITY)
        .assert_problem_type(&support::problem("unreadable-import"));

    let queued: Import = upload(&client, &ada, &source, Some(("f", LIST.as_bytes())))
        .send()
        .await
        .assert_status(StatusCode::ACCEPTED)
        .json();
    let about = About::new(&client, &ada, queued.id);
    let place = |choice: &str| json!({ "action": "place_list", "list": "not_interested", "choice": choice });
    let early = about.decide(place("blocklist"));
    refused(early, StatusCode::CONFLICT, "import-item-not-resolvable").await;
    work(&env).await;
    accepted(about.match_row(1, BREAKING_BAD)).await;
    let planned = accepted(about.match_row(2, FIGHT_CLUB)).await;

    let first = &planned.items[0];
    let row = first.source.as_ref().unwrap();
    assert_eq!(row.numbers, [1, 2]);
    assert_eq!(row.country.as_deref(), Some("KR"));
    assert_eq!(first.episode_note, Some(ImportEpisodeNote::NoneWatched));
    assert_eq!(first.plan.as_ref().unwrap().plays, 0);
    assert_eq!(planned.items[1].plan, None);
    assert_eq!(planned.readiness.unplaced, [ImportList::NotInterested]);
    let waiting = |choice| ImportListRows {
        list: ImportList::NotInterested,
        rows: vec![2],
        choice,
    };
    assert_eq!(planned.lists, [waiting(None)]);
    refused(about.adopt(), StatusCode::CONFLICT, "import-not-adoptable").await;

    let marked = json!({ "action": "mark_watched", "watched": true });
    let marked = accepted(about.decide(marked)).await;
    assert_eq!(marked.items[0].plan.as_ref().unwrap().plays, 16);
    let missing = json!({ "action": "mark_watched", "watched": true, "rows": [2] });
    let missing = about.decide(missing);
    refused(missing, StatusCode::CONFLICT, "import-item-not-resolvable").await;
    for (choice, chosen) in [
        ("set_aside", ImportListChoice::SetAside),
        ("planning", ImportListChoice::Planning),
        ("blocklist", ImportListChoice::Blocklist),
    ] {
        let placed = accepted(about.decide(place(choice))).await;
        assert_eq!(placed.lists, [waiting(Some(chosen))]);
        assert!(placed.readiness.ready);
    }
    let adopted = accepted(about.adopt()).await;
    let blocked = adopted.items[1].plan.as_ref().unwrap();
    assert_eq!(blocked.effect, ImportEffect::Blocklisted);
    let listed: serde_json::Value = client
        .get("/api/v1/blocklist")
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1));
    client.assert_conformance();
}

/// A row that looks like a later season logs nothing until its owner says it
/// is the first.
#[tokio::test]
async fn a_row_can_be_said_to_be_the_first_season() {
    let env = env!();
    let client = env.client();
    let ada = env.user(Role::User).await;
    let list = LIST
        .replace("2008", "2030")
        .replace("0/16", "16/16")
        .replace("Not Interested", "Completed");
    let queued: Import = upload(
        &client,
        &ada,
        &[("source", "mdl_paste")],
        Some(("f", list.as_bytes())),
    )
    .send()
    .await
    .assert_status(StatusCode::ACCEPTED)
    .json();
    let about = About::new(&client, &ada, queued.id);
    work(&env).await;
    let matched = accepted(about.match_row(1, BREAKING_BAD)).await;
    let row = &matched.items[0];
    assert_eq!(row.episode_note, Some(ImportEpisodeNote::LaterSeason));
    assert_eq!(row.plan.as_ref().unwrap().plays, 0);

    let first = |row: i32| json!({ "action": "first_season", "rows": [row], "first": true });
    let said = accepted(about.decide(first(1))).await;
    let row = &said.items[0];
    assert_eq!(row.episode_note, Some(ImportEpisodeNote::FirstSeason));
    assert_eq!(row.plan.as_ref().unwrap().plays, 16);
    let other = about.decide(first(2));
    refused(other, StatusCode::CONFLICT, "import-item-not-resolvable").await;
    client.assert_conformance();
}
