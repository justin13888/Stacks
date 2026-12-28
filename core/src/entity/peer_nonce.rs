use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

/// The nonce of a signed request a peer sent, kept until the request could no
/// longer be accepted anyway.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "peer_nonces")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Of the key that signed the request.
    pub fingerprint: String,
    pub nonce: String,
    pub keep_until: DateTimeWithTimeZone,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
