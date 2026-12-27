//! Thin SeaORM queries for sessions and pending OIDC logins.

use chrono::Utc;
use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, Order, QueryFilter,
    QueryOrder,
};
use uuid::Uuid;

use crate::db::now;
use crate::entity::{oidc_login_state, session};

// --- Sessions ---

pub async fn insert_session<C: ConnectionTrait>(
    db: &C,
    model: session::ActiveModel,
) -> Result<session::Model, DbErr> {
    model.insert(db).await
}

pub async fn find_session_by_hash<C: ConnectionTrait>(
    db: &C,
    token_hash: &str,
) -> Result<Option<session::Model>, DbErr> {
    session::Entity::find()
        .filter(session::Column::TokenHash.eq(token_hash))
        .one(db)
        .await
}

/// End one session (sign-out or expiry). Sessions are credentials, not user
/// data, so ending one removes the row.
pub async fn end_session<C: ConnectionTrait>(db: &C, id: Uuid) -> Result<(), DbErr> {
    session::Entity::delete_by_id(id).exec(db).await.map(|_| ())
}

/// End one of a user's sessions. Returns whether it existed.
pub async fn end_user_session<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    id: Uuid,
) -> Result<bool, DbErr> {
    session::Entity::delete_many()
        .filter(session::Column::Id.eq(id))
        .filter(session::Column::UserId.eq(user_id))
        .exec(db)
        .await
        .map(|r| r.rows_affected > 0)
}

/// Record that a session was just used.
pub async fn touch_session<C: ConnectionTrait>(db: &C, id: Uuid) -> Result<(), DbErr> {
    session::ActiveModel {
        id: Unchanged(id),
        last_seen_at: Set(now()),
        ..Default::default()
    }
    .update(db)
    .await
    .map(|_| ())
}

/// A user's unexpired sessions, newest first.
pub async fn list_sessions<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
) -> Result<Vec<session::Model>, DbErr> {
    session::Entity::find()
        .filter(session::Column::UserId.eq(user_id))
        .filter(session::Column::ExpiresAt.gt(Utc::now()))
        .order_by(session::Column::Id, Order::Desc)
        .all(db)
        .await
}

pub async fn end_user_sessions<C: ConnectionTrait>(db: &C, user_id: Uuid) -> Result<(), DbErr> {
    session::Entity::delete_many()
        .filter(session::Column::UserId.eq(user_id))
        .exec(db)
        .await
        .map(|_| ())
}

pub async fn end_expired_sessions<C: ConnectionTrait>(db: &C) -> Result<(), DbErr> {
    session::Entity::delete_many()
        .filter(session::Column::ExpiresAt.lt(Utc::now()))
        .exec(db)
        .await
        .map(|_| ())
}

// --- Pending OIDC logins ---

pub async fn insert_login_state<C: ConnectionTrait>(
    db: &C,
    model: oidc_login_state::ActiveModel,
) -> Result<(), DbErr> {
    model.insert(db).await.map(|_| ())
}

/// Consume a pending login. Removing it on read makes `state` single-use, so
/// a replayed callback cannot succeed twice.
pub async fn take_login_state<C: ConnectionTrait>(
    db: &C,
    state: &str,
) -> Result<Option<oidc_login_state::Model>, DbErr> {
    let found = oidc_login_state::Entity::find()
        .filter(oidc_login_state::Column::State.eq(state))
        .one(db)
        .await?;
    if let Some(f) = &found {
        let removed = oidc_login_state::Entity::delete_by_id(f.id)
            .exec(db)
            .await?;
        // Lost a race with a concurrent callback for the same state.
        if removed.rows_affected == 0 {
            return Ok(None);
        }
    }
    Ok(found)
}

/// Best-effort cleanup of abandoned logins.
pub async fn purge_expired_login_states<C: ConnectionTrait>(db: &C) -> Result<(), DbErr> {
    oidc_login_state::Entity::delete_many()
        .filter(oidc_login_state::Column::ExpiresAt.lt(Utc::now()))
        .exec(db)
        .await
        .map(|_| ())
}
