//! Reading a backup document of any version this release knows.
//!
//! A document is identified by its `format` member and versioned by
//! `format_version`. A version newer than [`FORMAT_VERSION`] is refused: this
//! release cannot know what it holds. An older one is upgraded one version at
//! a time by the explicit migrations in [`MIGRATIONS`], each a function from
//! the JSON of version `n` to the JSON of version `n + 1`, so a document
//! written by any earlier release reads as the current [`Backup`].
//!
//! Version 0 is the pre-release export (`{"version": 1, "entries": [...]}`
//! with one row per live entry), which carried no `format` member.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::format::{Backup, FORMAT, FORMAT_VERSION};
use crate::media::MediaId;

/// Why a document cannot be read as a backup.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// Not JSON, not a Stacks backup, or not a valid one.
    #[error("{0}")]
    Unreadable(String),
    /// Written by a newer Stacks than this one.
    #[error(
        "the backup is format version {found}; this release reads up to version {supported}. \
         Restore it with a newer Stacks."
    )]
    UnsupportedVersion { found: u64, supported: u32 },
}

/// One upgrade step: the document of version `n` (its index) to `n + 1`.
type Migration = fn(Value) -> Result<Value, ReadError>;

/// Every upgrade step, oldest first. `MIGRATIONS[n]` turns version `n` into
/// `n + 1`, so there are exactly [`FORMAT_VERSION`] of them.
const MIGRATIONS: [Migration; FORMAT_VERSION as usize] =
    [v0_to_v1, v1_to_v2, v2_to_v3, v3_to_v4, v4_to_v5, v5_to_v6];

/// A document read and brought up to the current version.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadBackup {
    pub backup: Backup,
    /// The version the document was written in.
    pub read_version: u32,
    /// The notification channels an older document held, which this release
    /// has no use for.
    pub left_out_channels: Vec<LeftOutChannel>,
}

/// A notification channel of an older backup, by what its owner called it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOutChannel {
    pub name: String,
    /// `webhook` or `apprise`.
    pub channel_type: String,
}

/// Parse a backup file of any supported version.
pub fn read(bytes: &[u8]) -> Result<ReadBackup, ReadError> {
    let doc: Value = serde_json::from_slice(bytes)
        .map_err(|e| ReadError::Unreadable(format!("the backup is not valid JSON: {e}")))?;
    let (mut doc, version) = identify(doc)?;
    let left_out_channels = channels(&doc).map(LeftOutChannel::read).collect();
    for migrate in &MIGRATIONS[version as usize..] {
        doc = migrate(doc)?;
    }
    let backup: Backup = serde_json::from_value(doc).map_err(|e| {
        ReadError::Unreadable(format!(
            "the backup is not a valid version {FORMAT_VERSION} document: {e}"
        ))
    })?;
    Ok(ReadBackup {
        backup,
        read_version: version,
        left_out_channels,
    })
}

/// The document's version, refusing what is not a backup or is too new.
fn identify(doc: Value) -> Result<(Value, u32), ReadError> {
    let Value::Object(map) = &doc else {
        return Err(not_a_backup());
    };
    match map.get("format") {
        Some(Value::String(f)) if f == FORMAT => {}
        Some(_) => return Err(not_a_backup()),
        None if map.contains_key("version") && map.contains_key("entries") => {
            return Ok((doc, 0));
        }
        None => return Err(not_a_backup()),
    }
    let found = map
        .get("format_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            ReadError::Unreadable("the backup has no numeric `format_version`".into())
        })?;
    match u32::try_from(found) {
        Ok(v) if v <= FORMAT_VERSION => Ok((doc, v)),
        _ => Err(ReadError::UnsupportedVersion {
            found,
            supported: FORMAT_VERSION,
        }),
    }
}

fn not_a_backup() -> ReadError {
    ReadError::Unreadable(format!(
        "the file is not a Stacks backup (no `\"format\": \"{FORMAT}\"` member)"
    ))
}

/// Version 0 → 1: each pre-release row (`title`, `status`, `score`,
/// `started_on`, `completed_on`) becomes an entry with its title and, when
/// either date is known, a first run carrying it at day precision. Version 0
/// held nothing else; its `progress` count named no episodes, so it cannot
/// become plays and is dropped.
fn v0_to_v1(doc: Value) -> Result<Value, ReadError> {
    let bad = |what: &str| ReadError::Unreadable(format!("version 0 backup: {what}"));
    let exported_at = doc
        .get("exported_at")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("no `exported_at`"))?
        .to_owned();
    let rows = doc
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("`entries` is not an array"))?;
    let mut titles = Vec::with_capacity(rows.len());
    let mut entries = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let at = |what: &str| bad(&format!("entry {i}: {what}"));
        let raw = row
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| at("no `title`"))?;
        let id = MediaId::parse(raw).map_err(|e| at(&e.to_string()))?;
        let title_id = Uuid::now_v7();
        titles.push(json!({
            "id": title_id,
            "name": raw,
            "kind": id.kind,
            "refs": [{
                "provider": id.provider.as_ref_provider(),
                "kind": id.kind,
                "external_id": id.external_id(),
                "primary": true,
            }],
        }));
        let date = |key: &str| row.get(key).cloned().filter(|v| !v.is_null());
        let (started, completed) = (date("started_on"), date("completed_on"));
        let precision = |d: &Option<Value>| d.as_ref().map(|_| json!("day"));
        let runs = if started.is_some() || completed.is_some() {
            vec![json!({
                "id": Uuid::now_v7(),
                "number": 1,
                "started_precision": precision(&started),
                "started_on": started,
                "completed_precision": precision(&completed),
                "completed_on": completed,
                "created_at": exported_at,
                "updated_at": exported_at,
                "plays": [],
            })]
        } else {
            Vec::new()
        };
        entries.push(json!({
            "id": Uuid::now_v7(),
            "title_id": title_id,
            "status": row.get("status").cloned().unwrap_or(Value::Null),
            "score": row.get("score").cloned().unwrap_or(Value::Null),
            "favourite": false,
            "notes": null,
            "deleted_at": null,
            "created_at": exported_at,
            "updated_at": exported_at,
            "runs": runs,
            "events": [],
            "tags": [],
        }));
    }
    Ok(json!({
        "format": FORMAT,
        "format_version": 1,
        "exported_at": exported_at,
        "generator": "stacks (pre-release export, upgraded)",
        "secrets_included": false,
        "user": null,
        "settings": Map::new(),
        "titles": titles,
        "entries": entries,
        "lists": [],
        "tags": [],
        "blocklist": [],
        "notification_channels": [],
    }))
}

/// The members a version 1 smart-list filter could hold.
const V1_FILTER_MEMBERS: [&str; 8] = [
    "media_type",
    "genre",
    "year_min",
    "year_max",
    "status",
    "score_min",
    "score_max",
    "sort",
];

/// Version 1 → 2: a smart list's `filter`, any object in version 1, becomes
/// the typed filter of version 2, which adds the `category`, `tag` and
/// `user_score_*` members and the `library` source. A member version 1 did
/// not define meant nothing to it and is dropped, as is a `null` one, so the
/// filter selects what it selected. A filter that is not an object is
/// refused.
fn v1_to_v2(mut doc: Value) -> Result<Value, ReadError> {
    let lists = doc.get_mut("lists").and_then(Value::as_array_mut);
    for (i, list) in lists.into_iter().flatten().enumerate() {
        match list.get_mut("filter") {
            None | Some(Value::Null) => {}
            Some(Value::Object(members)) => {
                members.retain(|k, v| V1_FILTER_MEMBERS.contains(&k.as_str()) && !v.is_null());
            }
            Some(_) => {
                return Err(ReadError::Unreadable(format!(
                    "version 1 backup: list {i}'s filter is not an object"
                )));
            }
        }
    }
    if let Value::Object(map) = &mut doc {
        map.insert("format_version".into(), json!(2));
    }
    Ok(doc)
}

/// The notification channels of a document older than version 3.
fn channels(doc: &Value) -> impl Iterator<Item = &Value> {
    let channels = doc.get("notification_channels").and_then(Value::as_array);
    channels.into_iter().flatten()
}

impl LeftOutChannel {
    fn read(channel: &Value) -> Self {
        let member = |name| {
            let value = channel.get(name).and_then(Value::as_str);
            value.unwrap_or("unknown").to_owned()
        };
        Self {
            name: member("name"),
            channel_type: member("channel_type"),
        }
    }
}

/// Version 2 → 3: users no longer make notification channels, so each one is
/// dropped with its configuration, and with it `secrets_included`. What the
/// channels were subscribed to becomes the switches of version 3: an event is
/// on when a channel that was on had it on.
fn v2_to_v3(mut doc: Value) -> Result<Value, ReadError> {
    let mut switches: Vec<(Value, bool, Value)> = Vec::new();
    for channel in channels(&doc) {
        let on = |v: &Value| v.get("enabled") == Some(&Value::Bool(true));
        let subscriptions = channel.get("subscriptions").and_then(Value::as_array);
        for subscription in subscriptions.into_iter().flatten() {
            let member = |name| subscription.get(name).cloned().unwrap_or(Value::Null);
            let event = member("event_type");
            let enabled = on(channel) && on(subscription);
            match switches.iter_mut().find(|(e, ..)| *e == event) {
                Some((_, on, _)) => *on |= enabled,
                None => switches.push((event, enabled, member("created_at"))),
            }
        }
    }
    let switches: Vec<Value> = switches
        .into_iter()
        .map(|(event, enabled, created_at)| {
            json!({
                "id": Uuid::now_v7(),
                "event_type": event,
                "enabled": enabled,
                "created_at": created_at,
                "updated_at": created_at,
            })
        })
        .collect();
    if let Value::Object(map) = &mut doc {
        map.remove("notification_channels");
        map.remove("secrets_included");
        map.insert("notifications".into(), switches.into());
        map.insert("format_version".into(), json!(3));
    }
    Ok(doc)
}

/// Version 3 → 4: a play's `source` may be `beam`, which no version 3 document
/// has. Nothing else changed.
fn v3_to_v4(mut doc: Value) -> Result<Value, ReadError> {
    if let Value::Object(map) = &mut doc {
        map.insert("format_version".into(), json!(4));
    }
    Ok(doc)
}

/// Version 4 → 5: `choices` is new, and nobody had made one.
fn v4_to_v5(mut doc: Value) -> Result<Value, ReadError> {
    if let Value::Object(map) = &mut doc {
        map.insert("choices".into(), json!([]));
        map.insert("format_version".into(), json!(5));
    }
    Ok(doc)
}

/// Version 5 → 6: `positions` is new, and there were none.
fn v5_to_v6(mut doc: Value) -> Result<Value, ReadError> {
    if let Value::Object(map) = &mut doc {
        map.insert("positions".into(), json!([]));
        map.insert("format_version".into(), json!(6));
    }
    Ok(doc)
}

#[cfg(test)]
mod tests;
