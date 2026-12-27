//! The outbox: every alert owed, in PostgreSQL.
//!
//! A row is one alert for one user on one channel, under a unique key, so
//! raising the same event twice adds nothing. Rows waiting for a channel are
//! folded into one *batch* per user, whose text is fixed when it is made: a
//! retry sends the same message under the same id. A row counts as delivered
//! only when its batch does, and stays afterwards as the record that stops
//! the event being raised again.

use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, QueryResult, Statement,
    TransactionTrait, Value,
};
use uuid::Uuid;

use super::NotificationEvent;
use super::address::reachable;
use crate::entity::enums::ChannelType;
use crate::entity::notification_batch;

/// The most bytes of text a folded message lists alerts in. Well inside
/// Matrix's 64 KiB event limit.
const FOLDED_BYTES: usize = 16 * 1024;

fn sql(text: impl Into<String>, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, text, values)
}

/// Queue `event` for each of `users` on each of `channels`, for those who
/// switched the event on and have an address there. Call it in the
/// transaction of the change that caused the event, so neither is ever
/// recorded without the other.
///
/// Returns how many alerts were added: an event already queued, or already
/// delivered, adds none. Each user's row is locked `FOR KEY SHARE`, so an
/// account being purged is skipped rather than written to.
pub async fn enqueue<C: ConnectionTrait>(
    db: &C,
    channels: &[ChannelType],
    users: &[Uuid],
    event: &NotificationEvent,
) -> Result<u64, DbErr> {
    if channels.is_empty() || users.is_empty() {
        return Ok(0);
    }
    let (title, body) = event.render();
    let channels: Vec<String> = channels.iter().map(|c| c.as_str().to_owned()).collect();
    let added = db
        .execute_raw(sql(
            format!(
                "INSERT INTO notification_outbox \
                     (user_id, channel, event_type, event_key, title, body) \
                 SELECT u.id, c.channel, $3, $4, $5, $6 \
                 FROM users u \
                 JOIN notification_preferences p \
                     ON p.user_id = u.id AND p.event_type = $3 AND p.enabled \
                 CROSS JOIN unnest($2::text[]) AS c (channel) \
                 WHERE u.id = ANY($1) AND {} \
                 FOR KEY SHARE OF u \
                 ON CONFLICT ON CONSTRAINT notification_outbox_key DO NOTHING",
                reachable("c.channel")
            ),
            [
                users.to_vec().into(),
                channels.into(),
                event.event_type().as_str().into(),
                event.key().into(),
                title.into(),
                body.into(),
            ],
        ))
        .await?;
    Ok(added.rows_affected())
}

/// SQL: the open batches of channel `$1` due at `$2` whose user can be
/// reached.
fn due_batches() -> String {
    format!(
        "FROM notification_batches b JOIN users u ON u.id = b.user_id \
         WHERE b.channel = $1 AND b.delivered_at IS NULL AND b.next_attempt_at <= $2 AND {}",
        reachable("$1::text")
    )
}

/// SQL: the alerts of channel `$1` in no batch, whose user can be reached
/// and has no batch on its way there.
fn unbatched() -> String {
    format!(
        "FROM notification_outbox o JOIN users u ON u.id = o.user_id \
         WHERE o.channel = $1 AND o.delivered_at IS NULL AND o.batch_id IS NULL AND {} \
         AND NOT EXISTS (SELECT 1 FROM notification_batches b \
             WHERE b.user_id = o.user_id AND b.channel = $1 AND b.delivered_at IS NULL)",
        reachable("$1::text")
    )
}

/// Whether [`claim`] would find something to send at `now`.
pub async fn has_due(
    db: &DatabaseConnection,
    channel: ChannelType,
    now: DateTime<Utc>,
) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(sql(
            format!(
                "SELECT EXISTS (SELECT 1 {}) OR EXISTS (SELECT 1 {}) AS due",
                due_batches(),
                unbatched()
            ),
            [channel.as_str().into(), now.into()],
        ))
        .await?;
    row.map_or(Ok(false), |r| r.try_get("", "due"))
}

/// Take the next message to send on `channel`: a batch whose time has come,
/// or a new one folding every alert one user has waiting. It is committed
/// with its attempt counted and a `lease` during which no other worker takes
/// it, before anything is sent; if this worker stops, the batch comes back
/// when the lease is over.
pub async fn claim(
    db: &DatabaseConnection,
    channel: ChannelType,
    now: DateTime<Utc>,
    lease: Duration,
) -> Result<Option<notification_batch::Model>, DbErr> {
    let until = now + lease;
    let again = notification_batch::Entity::find()
        .from_raw_sql(sql(
            format!(
                "UPDATE notification_batches SET attempts = attempts + 1, next_attempt_at = $3 \
                 WHERE id = (SELECT b.id {} ORDER BY b.next_attempt_at, b.id LIMIT 1 \
                     FOR UPDATE OF b SKIP LOCKED) \
                 RETURNING *",
                due_batches()
            ),
            [channel.as_str().into(), now.into(), until.into()],
        ))
        .one(db)
        .await?;
    if again.is_some() {
        return Ok(again);
    }

    let txn = db.begin().await?;
    // The user's row is the lock: two workers never fold for one user at
    // once. The unique index on open batches settles what is left.
    let Some(user) = txn
        .query_one_raw(sql(
            format!(
                "SELECT u.id {} ORDER BY o.created_at, o.id LIMIT 1 \
                 FOR NO KEY UPDATE OF u SKIP LOCKED",
                unbatched()
            ),
            [channel.as_str().into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let user: Uuid = user.try_get("", "id")?;
    let rows = txn
        .query_all_raw(sql(
            "SELECT id, title, body FROM notification_outbox \
             WHERE user_id = $1 AND channel = $2 AND delivered_at IS NULL AND batch_id IS NULL \
             ORDER BY created_at, id FOR UPDATE",
            [user.into(), channel.as_str().into()],
        ))
        .await?;
    let alerts = rows
        .iter()
        .map(Alert::read)
        .collect::<Result<Vec<_>, _>>()?;
    if alerts.is_empty() {
        return Ok(None);
    }
    let (title, body) = fold(&alerts);
    let Some(batch) = notification_batch::Entity::find()
        .from_raw_sql(sql(
            "INSERT INTO notification_batches \
                 (id, user_id, channel, title, body, attempts, next_attempt_at) \
             VALUES ($1, $2, $3, $4, $5, 1, $6) \
             ON CONFLICT (user_id, channel) WHERE delivered_at IS NULL DO NOTHING \
             RETURNING *",
            [
                Uuid::now_v7().into(),
                user.into(),
                channel.as_str().into(),
                title.into(),
                body.into(),
                until.into(),
            ],
        ))
        .one(&txn)
        .await?
    else {
        return Ok(None);
    };
    let ids: Vec<Uuid> = alerts.iter().map(|a| a.id).collect();
    txn.execute_raw(sql(
        "UPDATE notification_outbox SET batch_id = $1 WHERE id = ANY($2)",
        [batch.id.into(), ids.into()],
    ))
    .await?;
    txn.commit().await?;
    Ok(Some(batch))
}

/// The channel took `batch`: it and every alert in it are delivered.
pub async fn delivered(
    db: &DatabaseConnection,
    batch: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DbErr> {
    let txn = db.begin().await?;
    for text in [
        "UPDATE notification_batches SET delivered_at = $2, last_error = NULL \
         WHERE id = $1 AND delivered_at IS NULL",
        "UPDATE notification_outbox SET delivered_at = $2 \
         WHERE batch_id = $1 AND delivered_at IS NULL",
    ] {
        txn.execute_raw(sql(text, [batch.into(), now.into()]))
            .await?;
    }
    txn.commit().await
}

/// An attempt at `batch` failed: try again at `retry_at`.
pub async fn failed(
    db: &DatabaseConnection,
    batch: Uuid,
    now: DateTime<Utc>,
    retry_at: DateTime<Utc>,
    error: &str,
) -> Result<(), DbErr> {
    db.execute_raw(sql(
        "UPDATE notification_batches \
         SET next_attempt_at = $3, last_error = $4, last_failed_at = $2 \
         WHERE id = $1 AND delivered_at IS NULL",
        [batch.into(), now.into(), retry_at.into(), error.into()],
    ))
    .await?;
    Ok(())
}

/// Hand a claimed batch back, to be tried at once: the worker is stopping.
pub async fn release(
    db: &DatabaseConnection,
    batch: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DbErr> {
    db.execute_raw(sql(
        "UPDATE notification_batches SET next_attempt_at = $2 \
         WHERE id = $1 AND delivered_at IS NULL",
        [batch.into(), now.into()],
    ))
    .await?;
    Ok(())
}

/// What is waiting on one channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Backlog {
    /// Alerts not delivered yet, whatever they wait for.
    pub waiting: u64,
    /// When the oldest of them was raised.
    pub oldest: Option<DateTime<Utc>>,
    /// Messages whose last attempt failed.
    pub failing: u64,
    /// What the latest of those failures was, and when.
    pub last_error: Option<String>,
    pub last_failed_at: Option<DateTime<Utc>>,
}

/// What is waiting on `channel`.
pub async fn backlog(db: &DatabaseConnection, channel: ChannelType) -> Result<Backlog, DbErr> {
    let of = |text: &'static str| sql(text, [channel.as_str().into()]);
    let mut found = Backlog::default();
    if let Some(row) = db
        .query_one_raw(of("SELECT count(*) AS waiting, min(created_at) AS oldest \
             FROM notification_outbox WHERE channel = $1 AND delivered_at IS NULL"))
        .await?
    {
        found.waiting = count(&row, "waiting")?;
        found.oldest = row.try_get("", "oldest")?;
    }
    if let Some(row) = db
        .query_one_raw(of(
            "SELECT count(*) OVER () AS failing, last_error, last_failed_at \
             FROM notification_batches \
             WHERE channel = $1 AND delivered_at IS NULL AND last_error IS NOT NULL \
             ORDER BY last_failed_at DESC NULLS LAST LIMIT 1",
        ))
        .await?
    {
        found.failing = count(&row, "failing")?;
        found.last_error = row.try_get("", "last_error")?;
        found.last_failed_at = row.try_get("", "last_failed_at")?;
    }
    Ok(found)
}

fn count(row: &QueryResult, column: &str) -> Result<u64, DbErr> {
    Ok(u64::try_from(row.try_get::<i64>("", column)?).unwrap_or(0))
}

/// One waiting alert.
struct Alert {
    id: Uuid,
    title: String,
    body: String,
}

impl Alert {
    fn read(row: &QueryResult) -> Result<Self, DbErr> {
        Ok(Self {
            id: row.try_get("", "id")?,
            title: row.try_get("", "title")?,
            body: row.try_get("", "body")?,
        })
    }
}

/// One message saying what `alerts` say: a single alert as it is, several as
/// a list, oldest first, up to [`FOLDED_BYTES`].
fn fold(alerts: &[Alert]) -> (String, String) {
    if let [only] = alerts {
        return (only.title.clone(), only.body.clone());
    }
    let mut body = String::new();
    for (listed, alert) in alerts.iter().enumerate() {
        let line = format!("- {}: {}\n", alert.title, alert.body);
        if body.len() + line.len() > FOLDED_BYTES {
            body.push_str(&format!("and {} more", alerts.len() - listed));
            break;
        }
        body.push_str(&line);
    }
    (
        format!("{} notifications from Stacks", alerts.len()),
        body.trim_end().to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alerts(n: usize) -> Vec<Alert> {
        (0..n)
            .map(|i| Alert {
                id: Uuid::nil(),
                title: format!("t{i}"),
                body: "b".into(),
            })
            .collect()
    }

    #[test]
    fn one_alert_is_sent_as_it_is_and_several_as_a_bounded_list() {
        assert_eq!(fold(&alerts(1)), ("t0".into(), "b".into()));
        assert_eq!(
            fold(&alerts(2)),
            (
                "2 notifications from Stacks".into(),
                "- t0: b\n- t1: b".into()
            )
        );
        let (title, body) = fold(&alerts(5000));
        assert_eq!(title, "5000 notifications from Stacks");
        assert!(body.len() <= FOLDED_BYTES + 32, "{}", body.len());
        let listed = body.lines().count() - 1;
        assert!(body.ends_with(&format!("and {} more", 5000 - listed)));
    }
}
