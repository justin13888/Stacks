use sea_orm::entity::prelude::*;

/// Which AniList entry each episode of a TMDB season is in, as the providers
/// last had it.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "anime_seasons")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// The TMDB show.
    pub media_id: Uuid,
    pub season: i32,
    /// The AniList id a Beam server gave the show, when that decided it.
    pub exact: Option<i32>,
    /// A list of [`Part`](crate::media::anime_match::Part)s.
    pub parts: Json,
    /// The ids of the AniList entries that were considered.
    pub entries: Vec<i32>,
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
