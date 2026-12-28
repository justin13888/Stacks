use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

use super::enums::LinkState;

/// A link between a user and their account on a Beam server. An ended one is
/// kept.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "beam_links")]
pub struct Model {
    /// The id both servers know the link by.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    /// The administrator's name for the Beam server.
    pub peer: String,
    pub state: LinkState,
    pub beam_account_id: String,
    pub beam_account_name: String,
    pub ended_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
