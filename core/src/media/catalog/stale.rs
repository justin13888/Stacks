//! Which snapshots the `metadata_refresh` job takes next.

use sea_orm::{ConnectionTrait, DbErr, EntityTrait};

use crate::entity::media;
use crate::media::id::Provider;

/// Snapshots due for a refresh, most overdue first: never fetched, or
/// fetched more than `fresh_for_secs` ago — or, for a show someone is
/// watching, new-episode detection not run (`episodes_checked_at`) for that
/// long. The second clause matters because a user read refreshes
/// `fetched_at` too, and a show its watchers open every day would otherwise
/// never be checked for new episodes. Titles of the providers in `except`
/// are left out.
///
/// A title whose refreshes keep failing backs off: it is retried no sooner
/// than `1h × 2^failures` (capped at a week) after its last attempt, so one
/// dead title cannot eat every batch.
pub async fn stale_snapshots<C: ConnectionTrait>(
    db: &C,
    fresh_for_secs: i64,
    limit: u64,
    except: &[Provider],
) -> Result<Vec<media::Model>, DbErr> {
    let sql = r#"
        SELECT m.* FROM media m
        CROSS JOIN LATERAL (
            SELECT m.kind = 'show' AND EXISTS (
                SELECT 1 FROM library_entries le
                WHERE le.media_id = m.id AND le.status = 'watching' AND le.deleted_at IS NULL
            ) AS watched
        ) w
        CROSS JOIN LATERAL (
            SELECT LEAST(
                COALESCE(m.fetched_at, '-infinity'::timestamptz),
                CASE WHEN w.watched
                     THEN COALESCE(m.episodes_checked_at, '-infinity'::timestamptz) END
            ) AS due_since
        ) d
        WHERE d.due_since < now() - make_interval(secs => $1)
          AND (m.refresh_failures = 0
               OR m.updated_at < now() - LEAST(
                    make_interval(hours => 1) * power(2, LEAST(m.refresh_failures, 8)),
                    make_interval(days => 7)))
          AND NOT EXISTS (
                SELECT 1 FROM media_refs r
                WHERE r.media_id = m.id AND r.is_primary AND r.provider = ANY($3))
        ORDER BY d.due_since, m.id
        LIMIT $2
    "#;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let except: Vec<String> = except
        .iter()
        .map(|p| p.as_ref_provider().as_str().to_owned())
        .collect();
    media::Entity::find()
        .from_raw_sql(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            sql,
            [(fresh_for_secs as f64).into(), limit.into(), except.into()],
        ))
        .all(db)
        .await
}
