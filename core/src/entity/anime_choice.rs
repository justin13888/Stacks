use sea_orm::entity::prelude::*;

use super::enums::{MediaKind, RefProvider};

/// What a user decided about a title from a Beam server that matched nothing
/// exactly. It applies to nobody else.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "anime_choices")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    /// The title as the server names it.
    pub provider: RefProvider,
    pub kind: MediaKind,
    pub external_id: String,
    /// The episode the choice starts with, and `None` for a movie. Later
    /// ones of the season follow it.
    pub season: Option<i32>,
    pub from_episode: Option<i32>,
    /// What it is here, or `None` when the user dismissed it.
    pub media_id: Option<Uuid>,
    pub target_season: Option<i32>,
    pub target_episode: Option<i32>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
