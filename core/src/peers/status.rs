//! How each peer was doing when last checked or heard from (`peer_status`).

use std::collections::HashMap;

use chrono::{DateTime, TimeDelta, Utc};
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::{Condition, OnConflict};
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::Peers;
use crate::entity::peer_status::{ActiveModel, Column, Entity, Model};

/// How old a recorded contact has to be before a request replaces it, so that
/// a busy peer does not write a row for every request.
const CONTACT_EVERY: TimeDelta = TimeDelta::minutes(1);

/// What a check came to.
pub(super) struct Outcome {
    pub at: DateTime<Utc>,
    /// `None` when the peer did not say, which leaves the last one standing.
    pub clock_difference: Option<i64>,
    /// `None` when the check passed.
    pub error: Option<String>,
}

fn row(name: &str) -> ActiveModel {
    ActiveModel {
        id: Set(Uuid::now_v7()),
        name: Set(name.to_owned()),
        reachable: NotSet,
        checked_at: NotSet,
        last_contact_at: NotSet,
        clock_difference_secs: NotSet,
        last_error: NotSet,
        last_failed_at: NotSet,
        created_at: NotSet,
        updated_at: NotSet,
    }
}

/// Record a check. What it did not learn stays as it was.
pub(super) async fn checked<C: ConnectionTrait>(
    db: &C,
    name: &str,
    outcome: Outcome,
) -> Result<(), DbErr> {
    let mut row = row(name);
    let mut learned = vec![Column::Reachable, Column::CheckedAt];
    row.reachable = Set(Some(outcome.error.is_none()));
    row.checked_at = Set(Some(outcome.at.into()));
    if outcome.clock_difference.is_some() {
        row.clock_difference_secs = Set(outcome.clock_difference);
        learned.push(Column::ClockDifferenceSecs);
    }
    if outcome.error.is_some() {
        row.last_error = Set(outcome.error);
        row.last_failed_at = Set(Some(outcome.at.into()));
        learned.extend([Column::LastError, Column::LastFailedAt]);
    } else {
        row.last_contact_at = Set(Some(outcome.at.into()));
        learned.push(Column::LastContactAt);
    }
    Entity::insert(row)
        .on_conflict(
            OnConflict::column(Column::Name)
                .update_columns(learned)
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(())
}

/// Record that a request of the peer's was accepted.
pub(super) async fn heard_from<C: ConnectionTrait>(
    db: &C,
    name: &str,
    at: DateTime<Utc>,
) -> Result<(), DbErr> {
    let mut row = row(name);
    row.last_contact_at = Set(Some(at.into()));
    Entity::insert(row)
        .on_conflict(
            OnConflict::column(Column::Name)
                .update_column(Column::LastContactAt)
                .action_cond_where(
                    Condition::any()
                        .add(Column::LastContactAt.is_null())
                        .add(Column::LastContactAt.lt(at - CONTACT_EVERY)),
                )
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(())
}

/// The recorded status of each configured peer, by name. One that was never
/// checked has none.
pub async fn of<C: ConnectionTrait>(
    db: &C,
    peers: &Peers,
) -> Result<HashMap<String, Model>, DbErr> {
    let names = peers.beam_servers().iter().map(|peer| peer.name());
    let rows = Entity::find()
        .filter(Column::Name.is_in(names))
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.name.clone(), row))
        .collect())
}
