//! Reading the library's side of a plan: what a user holds for many titles
//! at once.

use std::collections::{BTreeSet, HashMap, HashSet};

use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, FromQueryResult, QueryFilter,
    QueryOrder, QuerySelect, Statement,
};
use uuid::Uuid;

use super::plan::{Held, HeldRun};
use crate::entity::{blocklist, library_entry, watch_run};
use crate::library::{RunDate, repo};

/// How many titles one query names.
const TITLES: usize = 1_000;

/// One title in a user's library, or its trash.
pub(super) struct Tracked {
    pub entry: library_entry::Model,
    /// Its first run.
    pub first_run: Option<watch_run::Model>,
    pub held: Held,
}

#[derive(FromQueryResult)]
struct Watched {
    entry_id: Uuid,
    current: bool,
    season: Option<i32>,
    episode: Option<i32>,
}

/// Every title of `media_ids` the user has in their library or trash.
///
/// With `lock`, each entry is locked for the rest of the transaction, in one
/// order for every caller, so the library's own changes to them wait: every
/// one of those locks the entry first.
pub(super) async fn read<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    media_ids: &[Uuid],
    lock: bool,
) -> Result<HashMap<Uuid, Tracked>, DbErr> {
    let mut media_ids = media_ids.to_vec();
    media_ids.sort_unstable();
    media_ids.dedup();
    let mut out = HashMap::new();
    for titles in media_ids.chunks(TITLES) {
        let mut query = library_entry::Entity::find()
            .filter(library_entry::Column::UserId.eq(user_id))
            .filter(library_entry::Column::MediaId.is_in(titles.to_vec()))
            .order_by_asc(library_entry::Column::MediaId);
        if lock {
            query = query.lock_exclusive();
        }
        let entries = query.all(db).await?;
        let ids: Vec<Uuid> = entries.iter().map(|e| e.id).collect();
        if ids.is_empty() {
            continue;
        }
        let mut runs: HashMap<Uuid, Vec<watch_run::Model>> = HashMap::new();
        for run in watch_run::Entity::find()
            .filter(watch_run::Column::EntryId.is_in(ids.clone()))
            .order_by_asc(watch_run::Column::RunNumber)
            .all(db)
            .await?
        {
            runs.entry(run.entry_id).or_default().push(run);
        }
        let mut tags = repo::tags_for_entries(db, &ids).await?;
        let mut watched = watched(db, &ids).await?;
        for entry in entries {
            let runs = runs.remove(&entry.id).unwrap_or_default();
            let plays = watched.remove(&entry.id).unwrap_or_default();
            let held = Held {
                trashed: entry.deleted_at.is_some(),
                status: entry.status,
                score: entry.score,
                favourite: entry.favourite,
                notes: entry.notes.clone(),
                runs: runs
                    .iter()
                    .map(|r| HeldRun {
                        number: r.run_number,
                        started: RunDate::started(r),
                        completed: RunDate::completed(r),
                    })
                    .collect(),
                played: plays.iter().any(|p| p.current),
                ever_played: !plays.is_empty(),
                watched: plays
                    .iter()
                    .filter(|p| p.current)
                    .filter_map(|p| Some((p.season?, p.episode?)))
                    .collect(),
                tags: tags
                    .remove(&entry.id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|t| t.name)
                    .collect::<BTreeSet<_>>(),
            };
            let tracked = Tracked {
                first_run: runs.into_iter().next(),
                held,
                entry,
            };
            out.insert(tracked.entry.media_id, tracked);
        }
    }
    Ok(out)
}

/// Which of `media_ids` are on the user's blocklist.
pub(super) async fn blocked<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    media_ids: &[Uuid],
) -> Result<HashSet<Uuid>, DbErr> {
    let mut out = HashSet::new();
    for titles in media_ids.chunks(TITLES) {
        let found: Vec<Uuid> = blocklist::Entity::find()
            .select_only()
            .column(blocklist::Column::MediaId)
            .filter(blocklist::Column::UserId.eq(user_id))
            .filter(blocklist::Column::MediaId.is_in(titles.to_vec()))
            .into_tuple()
            .all(db)
            .await?;
        out.extend(found);
    }
    Ok(out)
}

/// The distinct episodes (or the movie) with a live play in each entry, and
/// whether it is in the entry's current run.
async fn watched<C: ConnectionTrait>(
    db: &C,
    entry_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Watched>>, DbErr> {
    let rows = Watched::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT r.entry_id, \
                r.run_number = (SELECT max(run_number) FROM watch_runs \
                                WHERE entry_id = r.entry_id) AS current, \
                s.number AS season, e.number AS episode \
         FROM watch_runs r \
         JOIN plays p ON p.run_id = r.id AND p.voided_at IS NULL \
         LEFT JOIN episodes e ON e.id = p.episode_id \
         LEFT JOIN seasons s ON s.id = e.season_id \
         WHERE r.entry_id = ANY($1)",
        [entry_ids.to_vec().into()],
    ))
    .all(db)
    .await?;
    let mut out: HashMap<Uuid, Vec<Watched>> = HashMap::new();
    for row in rows {
        out.entry(row.entry_id).or_default().push(row);
    }
    Ok(out)
}
