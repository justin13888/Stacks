//! The nonces peers have spent, in `peer_nonces`: a restart must not forget
//! them, or a request could be replayed across one.

use chrono::{DateTime, Utc};
use jiff::Timestamp;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, QueryFilter};
use stacks_link::Fingerprint;
use stacks_link::verify::NonceStore;
use uuid::Uuid;

use crate::entity::peer_nonce;

/// [`NonceStore`] over the database.
pub struct NonceTable<'a>(pub &'a DatabaseConnection);

impl NonceStore for NonceTable<'_> {
    type Error = DbErr;

    async fn insert(
        &self,
        peer: &Fingerprint,
        nonce: &str,
        keep_until: Timestamp,
    ) -> Result<bool, DbErr> {
        let keep_until = DateTime::from_timestamp(keep_until.as_second(), 0)
            .ok_or_else(|| DbErr::Custom("a nonce's expiry is out of range".to_owned()))?;
        let inserted = peer_nonce::Entity::insert_many([peer_nonce::ActiveModel {
            id: Set(Uuid::now_v7()),
            fingerprint: Set(peer.to_string()),
            nonce: Set(nonce.to_owned()),
            keep_until: Set(keep_until.into()),
            created_at: NotSet,
        }])
        .on_conflict(
            sea_orm::sea_query::OnConflict::columns([
                peer_nonce::Column::Fingerprint,
                peer_nonce::Column::Nonce,
            ])
            .do_nothing()
            .to_owned(),
        )
        .exec_without_returning(self.0)
        .await?;
        Ok(inserted == 1)
    }
}

/// Delete the nonces no request can be replayed with any more.
///
/// `now` is this server's clock, like the one requests are held to.
pub async fn forget_expired<C: ConnectionTrait>(db: &C, now: DateTime<Utc>) -> Result<u64, DbErr> {
    let deleted = peer_nonce::Entity::delete_many()
        .filter(peer_nonce::Column::KeepUntil.lt(now))
        .exec(db)
        .await?;
    Ok(deleted.rows_affected)
}
