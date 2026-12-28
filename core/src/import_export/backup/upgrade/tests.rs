use super::*;

fn v1(lists: Value) -> Value {
    json!({
        "format": FORMAT, "format_version": 1,
        "exported_at": "2026-10-01T12:00:00Z", "generator": "stacks 0.1.0",
        "secrets_included": false, "user": null, "settings": {},
        "titles": [], "entries": [], "lists": lists, "tags": [],
        "blocklist": [], "notification_channels": [],
    })
}

fn list(filter: Value) -> Value {
    json!({
        "id": Uuid::nil(), "name": "Smart", "description": null,
        "smart": true, "filter": filter, "deleted_at": null,
        "created_at": "2026-10-01T12:00:00Z",
        "updated_at": "2026-10-01T12:00:00Z", "items": [],
    })
}

#[test]
fn a_version_1_filter_keeps_what_it_selected() {
    let doc = v1(json!([
        list(json!({
            "media_type": ["show"], "genre": ["Drama"], "year_min": 2000,
            "year_max": null, "status": ["watching"], "score_min": 7,
            "score_max": 9, "sort": "trending",
            // Not version 1 members, so they never narrowed the list.
            "tag": ["comfort"], "category": "anime", "user_score_min": 80,
        })),
        list(Value::Null),
    ]));
    let read = read(doc.to_string().as_bytes()).expect("upgrades");
    assert_eq!(read.read_version, 1);
    let filter = read.backup.lists[0].filter.clone().expect("a filter");
    assert_eq!(
        filter,
        crate::media::filter::FilterQuery {
            media_type: Some(vec!["show".into()]),
            genre: Some(vec!["Drama".into()]),
            year_min: Some(2000),
            status: Some(vec!["watching".into()]),
            score_min: Some(7),
            score_max: Some(9),
            sort: Some("trending".into()),
            ..Default::default()
        }
    );
    assert_eq!(read.backup.lists[1].filter, None);
}

#[test]
fn a_version_1_filter_that_is_not_an_object_is_unreadable() {
    let doc = v1(json!([list(json!([1, 2]))]));
    assert!(matches!(
        read(doc.to_string().as_bytes()),
        Err(ReadError::Unreadable(why)) if why.contains("filter is not an object")
    ));
}

#[test]
fn version_2_channels_become_switches_and_are_named() {
    let at = "2026-10-01T12:00:00Z";
    let subscription = |event: &str, enabled: bool| {
        json!({
            "id": Uuid::nil(), "event_type": event, "enabled": enabled,
            "config": null, "created_at": at, "updated_at": at,
        })
    };
    let channel = |name: &str, enabled: bool, subscriptions: Value| {
        json!({
            "id": Uuid::nil(), "channel_type": "webhook", "name": name,
            "enabled": enabled, "config": {"url": "https://x.example/s3cr3t"},
            "created_at": at, "updated_at": at, "subscriptions": subscriptions,
        })
    };
    let mut doc = v1(json!([]));
    doc["format_version"] = json!(2);
    doc["notification_channels"] = json!([
        channel(
            "off",
            false,
            json!([subscription("import_completed", true)])
        ),
        channel(
            "home",
            true,
            json!([
                subscription("new_episode", true),
                subscription("import_completed", false),
            ])
        ),
    ]);
    let read = read(doc.to_string().as_bytes()).expect("upgrades");
    let names: Vec<&str> = read
        .left_out_channels
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["off", "home"]);
    assert_eq!(read.left_out_channels[0].channel_type, "webhook");
    let switches: Vec<(&str, bool)> = read
        .backup
        .notifications
        .iter()
        .map(|s| (s.event_type.as_str(), s.enabled))
        .collect();
    assert_eq!(
        switches,
        [("import_completed", false), ("new_episode", true)]
    );
    let written = serde_json::to_string(&read.backup).unwrap();
    assert!(!written.contains("s3cr3t"));
}

#[test]
fn a_newer_version_is_refused_by_number() {
    let doc = json!({"format": FORMAT, "format_version": FORMAT_VERSION + 1});
    let err = read(doc.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        err,
        ReadError::UnsupportedVersion {
            found: u64::from(FORMAT_VERSION + 1),
            supported: FORMAT_VERSION
        }
    );
    let huge = json!({"format": FORMAT, "format_version": u64::MAX});
    assert!(matches!(
        read(huge.to_string().as_bytes()),
        Err(ReadError::UnsupportedVersion { .. })
    ));
}

#[test]
fn what_is_not_a_backup_is_unreadable() {
    for raw in [
        "not json",
        "[]",
        r#"{"format": "something-else", "format_version": 1}"#,
        r#"{"hello": "world"}"#,
        r#"{"format": "stacks-backup"}"#,
        r#"{"format": "stacks-backup", "format_version": 1}"#,
    ] {
        assert!(
            matches!(read(raw.as_bytes()), Err(ReadError::Unreadable(_))),
            "{raw}"
        );
    }
}

#[test]
fn a_version_0_export_upgrades_to_the_current_format() {
    let v0 = json!({
        "version": 1,
        "exported_at": "2026-10-01T12:00:00Z",
        "entries": [
            {"title": "tmdb:movie:550", "status": "completed", "score": 90,
             "progress": null, "started_on": "2024-01-05", "completed_on": null},
            {"title": "anilist:show:21", "status": "watching", "score": null,
             "progress": 12, "started_on": null, "completed_on": null}
        ]
    });
    let read = read(v0.to_string().as_bytes()).expect("upgrades");
    assert_eq!(read.read_version, 0);
    let b = read.backup;
    assert_eq!(b.format_version, FORMAT_VERSION);
    assert_eq!(b.titles.len(), 2);
    assert_eq!(b.entries.len(), 2);
    let fight_club = &b.entries[0];
    assert_eq!(fight_club.title_id, b.titles[0].id);
    assert_eq!(fight_club.score, Some(90));
    let [run] = fight_club.runs.as_slice() else {
        panic!("one run")
    };
    assert_eq!(run.started_on, chrono::NaiveDate::from_ymd_opt(2024, 1, 5));
    assert_eq!(
        run.started_precision,
        Some(crate::entity::enums::DatePrecision::Day)
    );
    assert_eq!(run.completed_on, None);
    assert!(b.entries[1].runs.is_empty());
    assert_eq!(b.titles[1].refs[0].external_id, "21");
}

#[test]
fn version_3_reads_as_version_4_unchanged() {
    let v3 = v2_to_v3(v1_to_v2(v1(json!([]))).unwrap()).unwrap();
    let mut expected = v3.clone();
    expected["format_version"] = json!(4);
    assert_eq!(v3_to_v4(v3.clone()).unwrap(), expected);
    let read = read(v3.to_string().as_bytes()).unwrap();
    assert_eq!((read.read_version, read.backup.format_version), (3, 6));
}

#[test]
fn version_4_reads_as_version_5_without_choices() {
    let v3 = v2_to_v3(v1_to_v2(v1(json!([]))).unwrap()).unwrap();
    let v4 = v3_to_v4(v3).unwrap();
    let mut expected = v4.clone();
    expected["format_version"] = json!(5);
    expected["choices"] = json!([]);
    assert_eq!(v4_to_v5(v4.clone()).unwrap(), expected);
    let read = read(v4.to_string().as_bytes()).unwrap();
    assert_eq!((read.read_version, read.backup.format_version), (4, 6));
}

#[test]
fn version_5_reads_as_version_6_without_positions() {
    let v3 = v2_to_v3(v1_to_v2(v1(json!([]))).unwrap()).unwrap();
    let v5 = v4_to_v5(v3_to_v4(v3).unwrap()).unwrap();
    let mut expected = v5.clone();
    expected["format_version"] = json!(6);
    expected["positions"] = json!([]);
    assert_eq!(v5_to_v6(v5.clone()).unwrap(), expected);
    let read = read(v5.to_string().as_bytes()).unwrap();
    assert_eq!((read.read_version, read.backup.format_version), (5, 6));
}

#[test]
fn there_is_one_migration_per_older_version() {
    assert_eq!(MIGRATIONS.len(), FORMAT_VERSION as usize);
}
