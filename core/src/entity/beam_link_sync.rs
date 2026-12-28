use sea_orm::entity::prelude::*;

/// Where a link stands with its Beam server. Made when the link is first
/// seen, which starts its first merge.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "beam_link_sync")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub link_id: Uuid,
    /// The last title the first merge has queued: an episode, or a movie.
    pub merged_through: Option<Uuid>,
    /// When the first merge had queued everything.
    pub merged_at: Option<DateTimeWithTimeZone>,
    /// Deliveries that failed since the last one that did not.
    pub attempts: i32,
    pub next_attempt_at: DateTimeWithTimeZone,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
