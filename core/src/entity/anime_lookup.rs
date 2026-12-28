use sea_orm::entity::prelude::*;

/// An AniList entry whose TMDB show was looked for. What was found is in
/// [`anime_season`](super::anime_season).
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "anime_lookups")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub media_id: Uuid,
    /// `None` until the providers have answered once.
    pub checked_at: Option<DateTimeWithTimeZone>,
    /// Whether the next refresh job checks it.
    pub due: bool,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
