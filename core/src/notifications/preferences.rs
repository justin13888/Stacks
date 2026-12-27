//! Which events a user wants to hear about: one switch per event, off until
//! the user turns it on, for every channel at once.

use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter, Statement,
};
use uuid::Uuid;

use crate::entity::enums::NotificationEventType;
use crate::entity::notification_preference::{Column, Entity};

/// The events `user_id` has switched on.
pub async fn switched_on<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
) -> Result<Vec<NotificationEventType>, DbErr> {
    Ok(Entity::find()
        .filter(Column::UserId.eq(user_id))
        .filter(Column::Enabled.eq(true))
        .all(db)
        .await?
        .into_iter()
        .map(|p| p.event_type)
        .collect())
}

/// Switch `event` on or off for `user_id`.
pub async fn switch<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    event: NotificationEventType,
    on: bool,
) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO notification_preferences (id, user_id, event_type, enabled) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (user_id, event_type) DO UPDATE SET enabled = EXCLUDED.enabled \
         WHERE notification_preferences.enabled <> EXCLUDED.enabled",
        [
            Uuid::now_v7().into(),
            user_id.into(),
            event.as_str().into(),
            on.into(),
        ],
    ))
    .await?;
    Ok(())
}
