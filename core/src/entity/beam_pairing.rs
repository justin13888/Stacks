use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

/// A pairing the user approved. It becomes a link when the Beam server hands
/// back the confirmation, and is worth nothing once it has expired.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "beam_pairings")]
pub struct Model {
    /// The id the link will have.
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    /// The administrator's name for the Beam server.
    pub peer: String,
    /// SHA-256 of Beam's code.
    pub code_hash: String,
    /// SHA-256 of this server's confirmation, once Beam accepted the code.
    pub confirmation_hash: Option<String>,
    pub beam_account_id: Option<String>,
    pub beam_account_name: Option<String>,
    pub expires_at: DateTimeWithTimeZone,
    /// When it became a link.
    pub confirmed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
