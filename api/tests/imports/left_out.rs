//! What an older backup held and this server no longer has.

use kynos::http::StatusCode;
use serde_json::json;
use stacks_core::entity::enums::Role;
use uuid::Uuid;

use super::{RestoreReport, empty_backup, form, multipart};
use crate::support::{self, Credentials};

/// A backup from before the administrator owned the channels says which of
/// them it left out.
#[tokio::test]
async fn an_older_backups_channels_are_named_in_the_report() {
    let env = crate::env!();
    let client = env.client();
    let eve = env.user(Role::User).await;
    let mut older = empty_backup();
    older["notification_channels"] = json!([{
        "id": Uuid::now_v7(), "channel_type": "webhook", "name": "hook",
        "enabled": true, "config": null, "subscriptions": [],
        "created_at": "2026-10-01T00:00:00Z", "updated_at": "2026-10-01T00:00:00Z",
    }]);
    let older = older.to_string();
    let file = form(&[], Some(("backup.json", older.as_bytes())));
    let report: RestoreReport = client
        .post("/api/v1/imports/backup")
        .session(&eve)
        .body(&multipart(), file)
        .send()
        .await
        .assert_status(StatusCode::OK)
        .json();
    let [left_out] = report.left_out_channels.as_slice() else {
        panic!("one channel left out: {report:?}");
    };
    assert_eq!(
        (left_out.name.as_str(), left_out.channel_type.as_str()),
        ("hook", "webhook")
    );
    client.assert_conformance();
}
