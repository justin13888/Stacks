use sea_orm::entity::prelude::*;

/// Where a user stopped in a movie or an episode, whether or not the title is
/// in their library. There is one for each, and the newest change wins.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "resume_positions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    pub media_id: Uuid,
    /// `None` for a movie.
    pub episode_id: Option<Uuid>,
    /// `None` once it was cleared.
    pub position_ms: Option<i64>,
    /// The length of the file it was measured in, where that is known.
    pub duration_ms: Option<i64>,
    /// When the user moved it, or cleared it.
    pub changed_at: DateTimeWithTimeZone,
    /// The link the change came over, and `None` for one made here.
    pub link_id: Option<Uuid>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
