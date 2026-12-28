//! What a user decided about titles from Beam servers, in a backup.

use serde_json::{Value, json};
use stacks_core::import_export::backup::{self, RestoreError, RestoreMode, RestoreOptions};

use super::dataset::{choose, titles};
use super::{bytes, common, export};
use crate::test_db;

#[tokio::test]
async fn each_mode_keeps_or_takes_a_choice() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let (ada, eve) = (common::user(&t.db).await, common::user(&t.db).await);
    choose(&t.db, ada.id, &pool[1], 1, false).await;
    choose(&t.db, ada.id, &pool[1], 4, true).await;
    choose(&t.db, eve.id, &pool[3], 1, false).await;
    let theirs = export(&t.db, ada.id).await;
    assert_eq!(theirs.titles.len(), 1, "a chosen title is in the document");

    for (mode, updated, title) in [
        (RestoreMode::Skip, 0, &pool[3]),
        (RestoreMode::Merge, 0, &pool[3]),
        (RestoreMode::Overwrite, 1, &pool[1]),
    ] {
        let options = RestoreOptions {
            mode,
            dry_run: false,
        };
        let report = backup::restore(&t.db, eve.id, &bytes(&theirs), options)
            .await
            .unwrap();
        let inserted = u32::from(mode == RestoreMode::Skip);
        assert_eq!(report.choices.inserted, inserted, "{mode:?}");
        assert_eq!(report.choices.updated, updated, "{mode:?}");
        let mine = export(&t.db, eve.id).await.choices;
        let targets: Vec<_> = mine
            .iter()
            .map(|c| c.target.as_ref().map(|t| t.title_id))
            .collect();
        assert!(targets.contains(&Some(title.id)), "{mode:?}");
        assert!(targets.contains(&None), "{mode:?}: the dismissed one");
        assert_eq!(targets.len(), 2, "{mode:?}");
    }
}

#[tokio::test]
async fn a_choice_that_contradicts_itself_is_invalid() {
    let t = test_db!();
    let pool = titles(&t.db).await;
    let ada = common::user(&t.db).await;
    choose(&t.db, ada.id, &pool[1], 1, false).await;
    let doc = serde_json::to_value(export(&t.db, ada.id).await).unwrap();
    let edits: [(&str, Value); 6] = [
        ("/choices/0/provider", json!("mal")),
        ("/choices/0/external_id", json!("")),
        ("/choices/0/from", Value::Null),
        ("/choices/0/target/episode", Value::Null),
        ("/choices/0/target/episode/number", json!(-1)),
        ("/choices/0/target/title_id", json!(ada.id)),
    ];
    let restore = |doc: Value| {
        let db = t.db.clone();
        async move {
            let bytes = doc.to_string();
            backup::restore(&db, ada.id, bytes.as_bytes(), RestoreOptions::default()).await
        }
    };
    for (member, value) in edits {
        let mut doc = doc.clone();
        *doc.pointer_mut(member).unwrap() = value;
        let refused = restore(doc).await;
        assert!(
            matches!(refused, Err(RestoreError::Invalid(_))),
            "{member}: {refused:?}"
        );
    }
    // A movie cannot be taken for a show.
    let mut doc = doc.clone();
    doc["titles"][0]["kind"] = json!("movie");
    let refused = restore(doc).await;
    assert!(matches!(refused, Err(RestoreError::Invalid(_))));
}
