use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

/// How a configured peer was doing when last checked or heard from. A row
/// outlives its peer's removal from the configuration, and is not shown then.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "peer_status")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// The name the administrator configured.
    pub name: String,
    /// Whether the last check found the peer, with the configured key.
    /// `None` before the first one.
    pub reachable: Option<bool>,
    pub checked_at: Option<DateTimeWithTimeZone>,
    /// When it last passed a check, or sent a request that was accepted.
    pub last_contact_at: Option<DateTimeWithTimeZone>,
    /// How far its clock is ahead of this server's; negative when behind.
    pub clock_difference_secs: Option<i64>,
    /// What the last failed check came to. Kept after a later one passes.
    pub last_error: Option<String>,
    pub last_failed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
