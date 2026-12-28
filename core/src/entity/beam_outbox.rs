use sea_orm::entity::prelude::*;

use super::enums::WatchChangeKind;

/// A change one link has yet to deliver to its Beam server. Deleted once it
/// is delivered, a `progress` some time after.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "beam_outbox")]
pub struct Model {
    /// The event's id on the wire.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub link_id: Uuid,
    /// The order of the link's changes, which the database assigns.
    pub seq: i64,
    pub kind: WatchChangeKind,
    pub media_id: Uuid,
    pub episode_id: Option<Uuid>,
    pub at: DateTimeWithTimeZone,
    pub watched_at: Option<DateTimeWithTimeZone>,
    pub by_hand: bool,
    /// How many plays it stands for, in a first merge.
    pub play_count: Option<i32>,
    /// Where to resume, and `None` in a `progress` that clears it.
    pub position_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    /// When a `progress` was delivered. It is kept a little longer, so that
    /// the next one of its title is not sent too soon.
    pub sent_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
