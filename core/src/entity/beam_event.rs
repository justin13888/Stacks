use sea_orm::entity::prelude::*;

use super::enums::{BeamEventOutcome, HeldReason, WatchChangeKind};

/// An event a Beam server sent over a link. It is kept for good, so that a
/// repeated one is recognised. Of the resume positions, only the latest of
/// each title is.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "beam_events")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub link_id: Uuid,
    /// The id the Beam server gave it, unique within the link.
    pub event_id: Uuid,
    pub kind: WatchChangeKind,
    /// When the change was made, and never later than it arrived.
    pub at: DateTimeWithTimeZone,
    pub outcome: BeamEventOutcome,
    /// What its title was matched to.
    pub media_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    /// The whole [`WatchChange`](crate::streaming::WatchChange) of a held one.
    pub held: Option<Json>,
    pub held_reason: Option<HeldReason>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
