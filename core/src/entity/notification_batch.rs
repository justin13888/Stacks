use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

use super::enums::ChannelType;

/// One message to one user on one channel, carrying the alerts whose
/// `batch_id` names it. Its text never changes, so every attempt sends the
/// same message under the same id.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "notification_batches")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    pub channel: ChannelType,
    pub title: String,
    pub body: String,
    pub attempts: i32,
    /// Not tried again before this. A batch being sent has it a lease ahead,
    /// so one whose sender crashed comes back.
    pub next_attempt_at: DateTimeWithTimeZone,
    /// What the last failed attempt came to: never a secret, nor anything
    /// the message says.
    pub last_error: Option<String>,
    pub last_failed_at: Option<DateTimeWithTimeZone>,
    pub delivered_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
