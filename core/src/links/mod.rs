//! Links between Stacks accounts and Beam accounts (docs/peer-protocol.md).
//!
//! [`pairing`] makes one. Here is what becomes of it: who may use it
//! ([`Links::of_peer`]) and how it ends. A link ends on this side at once, and
//! a job tells the Beam server, however long that is down.
//!
//! A link is looked up together with whoever asks for it, the user or the peer
//! that signed the request, so nobody learns of another's. That its user is
//! deactivated suspends it, and is not written down.

pub mod pairing;

use std::sync::Arc;

use chrono::Utc;
use sea_orm::sea_query::{Condition, Expr, IntoCondition};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, TransactionTrait,
};
use uuid::Uuid;

use crate::entity::enums::{JobType, LinkState};
use crate::entity::{beam_link, beam_pairing, user};
use crate::jobs::handlers::link_end::{LinkEndPayload, MAX_ATTEMPTS};
use crate::jobs::repo::build_job;
use crate::peers::Peers;

/// The links of this server's users.
pub struct Links {
    db: DatabaseConnection,
    peers: Arc<Peers>,
}

/// Why a peer may not use a link.
#[derive(Debug, thiserror::Error)]
pub enum LinkRefusal {
    /// It was ended, never existed or is another peer's: the answer is the
    /// same, and makes the caller end its own side.
    #[error("the link was ended")]
    Ended,
    #[error("the link's account is disabled")]
    Suspended,
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

/// Why the user's link was not ended.
#[derive(Debug, thiserror::Error)]
pub enum EndError {
    #[error("no link of the user's has that id")]
    NotFound,
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

impl Links {
    pub fn new(db: DatabaseConnection, peers: Arc<Peers>) -> Self {
        Self { db, peers }
    }

    /// The user's newest link with each Beam server: the active one, or else
    /// the one that ended last.
    pub async fn of_user(&self, user_id: Uuid) -> Result<Vec<beam_link::Model>, DbErr> {
        let mut links = beam_link::Entity::find()
            .filter(beam_link::Column::UserId.eq(user_id))
            .order_by_desc(beam_link::Column::CreatedAt)
            .all(&self.db)
            .await?;
        let mut seen = std::collections::HashSet::new();
        links.retain(|link| seen.insert(link.peer.clone()));
        Ok(links)
    }

    /// The link `id`, for a request `peer` signed.
    pub async fn of_peer(&self, peer: &str, id: Uuid) -> Result<beam_link::Model, LinkRefusal> {
        let link = beam_link::Entity::find_by_id(id)
            .filter(beam_link::Column::Peer.eq(peer))
            .filter(beam_link::Column::State.eq(LinkState::Active))
            .one(&self.db)
            .await?
            .ok_or(LinkRefusal::Ended)?;
        let user = user::Entity::find_by_id(link.user_id).one(&self.db).await?;
        match user {
            Some(user) if user.is_active() => Ok(link),
            Some(_) => Err(LinkRefusal::Suspended),
            None => Err(LinkRefusal::Ended),
        }
    }

    /// End a link because its user asked to. One that has ended stays so.
    pub async fn end_by_user(&self, user_id: Uuid, id: Uuid) -> Result<(), EndError> {
        let own = Condition::all()
            .add(beam_link::Column::Id.eq(id))
            .add(beam_link::Column::UserId.eq(user_id));
        let txn = self.db.begin().await?;
        let ended = end_and_tell(&txn, own.clone()).await?;
        if ended == 0 && beam_link::Entity::find().filter(own).count(&txn).await? == 0 {
            return Err(EndError::NotFound);
        }
        txn.commit().await?;
        Ok(())
    }

    /// End a link, or a pairing yet to be confirmed, because `peer` ended its
    /// side. Does nothing for one it does not have.
    pub async fn end_by_peer(&self, peer: &str, id: Uuid) -> Result<(), DbErr> {
        let txn = self.db.begin().await?;
        // The pairing first: this waits for a confirmation under way, so the
        // link it makes is there to be ended.
        beam_pairing::Entity::delete_many()
            .filter(beam_pairing::Column::Id.eq(id))
            .filter(beam_pairing::Column::Peer.eq(peer))
            .filter(beam_pairing::Column::ConfirmedAt.is_null())
            .exec(&txn)
            .await?;
        let its = Condition::all()
            .add(beam_link::Column::Id.eq(id))
            .add(beam_link::Column::Peer.eq(peer));
        let ended = end(&txn, its).await?;
        txn.commit().await?;
        if !ended.is_empty() {
            tracing::info!(%peer, link = %id, "a Beam server ended a link");
        }
        Ok(())
    }
}

/// End the active links `which` selects, on this side.
async fn end<C: ConnectionTrait>(
    db: &C,
    which: impl IntoCondition,
) -> Result<Vec<beam_link::Model>, DbErr> {
    beam_link::Entity::update_many()
        .col_expr(
            beam_link::Column::State,
            Expr::value(LinkState::Ended.as_str()),
        )
        .col_expr(beam_link::Column::EndedAt, Expr::value(Utc::now()))
        .filter(which)
        .filter(beam_link::Column::State.eq(LinkState::Active))
        .exec_with_returning(db)
        .await
}

/// [`end`] them, and queue telling their Beam servers. Returns how many ended.
pub(crate) async fn end_and_tell<C: ConnectionTrait>(
    db: &C,
    which: impl IntoCondition,
) -> Result<usize, DbErr> {
    let ended = end(db, which).await?;
    for link in &ended {
        let payload = LinkEndPayload {
            peer: link.peer.clone(),
            link: link.id,
        };
        let payload = serde_json::to_value(payload).map_err(|e| DbErr::Json(e.to_string()))?;
        build_job(JobType::LinkEnd, Some(payload), MAX_ATTEMPTS)
            .insert(db)
            .await?;
        tracing::info!(peer = %link.peer, link = %link.id, "ended a link");
    }
    Ok(ended.len())
}
