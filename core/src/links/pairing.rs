//! Making a link: the Stacks side of "Pairing" in docs/peer-protocol.md.
//!
//! The user approves a code that came from Beam ([`Links::look_up`],
//! [`Links::approve`]), and Beam brings back the confirmation from the browser
//! session that began ([`Links::confirm`]). There is no link before that.

use chrono::{DateTime, TimeDelta, Utc};
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::{Condition, OnConflict};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, IntoActiveModel,
    PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait,
};
use stacks_link::wire::pairing::{PAIRING_LIFETIME_SECS, cancellation_url, completion_url};
use stacks_link::wire::{LinkAccount, LookUpPairing, RedeemPairing};
use stacks_link::{ClientError, KeyError, Token};
use uuid::Uuid;

use super::{LinkRefusal, Links, end_and_tell};
use crate::entity::enums::LinkState;
use crate::entity::{beam_link, beam_pairing, user};
use crate::peers::BeamPeer;

/// The longest account id or name of a Beam server's that is kept.
const MAX_ACCOUNT_TEXT: usize = 255;

/// What the user is asked to approve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOffer {
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The name of the Beam account.
    pub beam_account: String,
    /// Where the browser goes when the user cancels.
    pub cancel_url: String,
}

/// Why a pairing went no further.
#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    #[error("no Beam server is configured with that key")]
    UnknownServer,
    #[error("the pairing code is unknown, expired or used")]
    Refused,
    #[error("the account is already linked to that Beam server")]
    AlreadyLinked,
    #[error("the Beam server did not answer usably: {0}")]
    Unavailable(ClientError),
    #[error("no confirmation could be made: {0}")]
    Token(#[from] KeyError),
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

impl From<ClientError> for PairingError {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::PairingRefused => Self::Refused,
            e => Self::Unavailable(e),
        }
    }
}

/// Why a confirmation made no link.
#[derive(Debug, thiserror::Error)]
pub enum ConfirmError {
    #[error("the confirmation is unknown, expired or used")]
    Refused,
    /// It made a link before, which has been ended or suspended since.
    #[error(transparent)]
    Link(#[from] LinkRefusal),
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

fn hash(token: &Token) -> String {
    hex::encode(token.hash())
}

/// When a code or a confirmation made `now` is worth nothing any more.
fn expiry(now: DateTime<Utc>) -> DateTime<Utc> {
    now + TimeDelta::seconds(PAIRING_LIFETIME_SECS)
}

/// What is kept of an account a peer names. It is shown as text, and a peer
/// may send anything.
fn cleaned(account: LinkAccount) -> Result<LinkAccount, ClientError> {
    let id = account.id;
    if id.is_empty() || id.chars().count() > MAX_ACCOUNT_TEXT || id.contains(char::is_control) {
        return Err(ClientError::InvalidResponse);
    }
    let name: String = account
        .display_name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ACCOUNT_TEXT)
        .collect();
    let name = name.trim();
    Ok(LinkAccount {
        display_name: if name.is_empty() { &id } else { name }.to_owned(),
        id,
    })
}

/// The pairing `confirmation` completes, if `peer` holds it and it has not
/// expired.
async fn confirmable<C: ConnectionTrait>(
    db: &C,
    (peer, id): (&str, Uuid),
    confirmation: &Token,
    now: DateTime<Utc>,
    lock: bool,
) -> Result<beam_pairing::Model, ConfirmError> {
    let mut query = beam_pairing::Entity::find_by_id(id)
        .filter(beam_pairing::Column::Peer.eq(peer))
        .filter(beam_pairing::Column::ConfirmationHash.eq(hash(confirmation)))
        .filter(beam_pairing::Column::ExpiresAt.gt(now));
    if lock {
        query = query.lock_exclusive();
    }
    query.one(db).await?.ok_or(ConfirmError::Refused)
}

impl Links {
    /// The Beam server whose key has this fingerprint, if the user has no
    /// link with it.
    async fn unlinked(&self, user_id: Uuid, server: &str) -> Result<&BeamPeer, PairingError> {
        let peer = server
            .parse()
            .ok()
            .and_then(|fingerprint| self.peers.find(&fingerprint))
            .ok_or(PairingError::UnknownServer)?;
        if linked(&self.db, user_id, peer.name()).await? {
            return Err(PairingError::AlreadyLinked);
        }
        Ok(peer)
    }

    /// Ask the Beam server whose code this is. Nothing is spent or stored.
    pub async fn look_up(
        &self,
        user_id: Uuid,
        server: &str,
        code: Token,
    ) -> Result<PairingOffer, PairingError> {
        let peer = self.unlinked(user_id, server).await?;
        let found = peer
            .client()
            .look_up_pairing(&LookUpPairing { code })
            .await?;
        Ok(PairingOffer {
            server: peer.name().to_owned(),
            beam_account: cleaned(found.account)?.display_name,
            cancel_url: cancellation_url(peer.address()).into(),
        })
    }

    /// Spend a code the user approved. Returns where the browser takes the
    /// confirmation, which is a secret.
    ///
    /// A Beam server that did not answer may have spent the code for the
    /// link's id, so the id is written down before it is asked, and approving
    /// again asks with the same one.
    pub async fn approve(
        &self,
        user: &user::Model,
        server: &str,
        code: Token,
    ) -> Result<String, PairingError> {
        let peer = self.unlinked(user.id, server).await?;
        let pairing = self.begin(user.id, peer.name(), &code).await?;
        let redeemed = peer
            .client()
            .redeem_pairing(&RedeemPairing {
                code,
                link: pairing.id,
                account: LinkAccount {
                    id: user.id.to_string(),
                    display_name: user.display_name.chars().take(MAX_ACCOUNT_TEXT).collect(),
                },
            })
            .await?;
        let account = cleaned(redeemed.account)?;
        let confirmation = Token::generate()?;
        // Its ten minutes start now, however late in the code's this is.
        let kept = beam_pairing::Entity::update_many()
            .set(beam_pairing::ActiveModel {
                confirmation_hash: Set(Some(hash(&confirmation))),
                beam_account_id: Set(Some(account.id)),
                beam_account_name: Set(Some(account.display_name)),
                expires_at: Set(expiry(Utc::now()).into()),
                ..Default::default()
            })
            .filter(beam_pairing::Column::Id.eq(pairing.id))
            .filter(beam_pairing::Column::ConfirmedAt.is_null())
            .exec(&self.db)
            .await?;
        if kept.rows_affected == 0 {
            // The Beam server ended it in the meantime.
            return Err(PairingError::Refused);
        }
        Ok(completion_url(peer.address(), &confirmation).into())
    }

    /// The pairing of this code, new unless the same user approved it before.
    async fn begin(
        &self,
        user_id: Uuid,
        peer: &str,
        code: &Token,
    ) -> Result<beam_pairing::Model, PairingError> {
        let now = Utc::now();
        beam_pairing::Entity::delete_many()
            .filter(beam_pairing::Column::ExpiresAt.lte(now))
            .exec(&self.db)
            .await?;
        let code_hash = hash(code);
        beam_pairing::Entity::insert_many([beam_pairing::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            peer: Set(peer.to_owned()),
            code_hash: Set(code_hash.clone()),
            confirmation_hash: Set(None),
            beam_account_id: Set(None),
            beam_account_name: Set(None),
            expires_at: Set(expiry(now).into()),
            confirmed_at: Set(None),
            created_at: NotSet,
            updated_at: NotSet,
        }])
        .on_conflict(
            OnConflict::column(beam_pairing::Column::CodeHash)
                .do_nothing()
                .to_owned(),
        )
        .exec_without_returning(&self.db)
        .await?;
        beam_pairing::Entity::find()
            .filter(beam_pairing::Column::CodeHash.eq(code_hash))
            .filter(beam_pairing::Column::UserId.eq(user_id))
            .filter(beam_pairing::Column::Peer.eq(peer))
            .filter(beam_pairing::Column::ConfirmedAt.is_null())
            .one(&self.db)
            .await?
            .ok_or(PairingError::Refused)
    }

    /// Make the link, because `peer` brought back the confirmation. Repeating
    /// it succeeds for as long as the link stands.
    pub async fn confirm(
        &self,
        peer: &str,
        id: Uuid,
        confirmation: &Token,
    ) -> Result<(), ConfirmError> {
        let now = Utc::now();
        let txn = self.db.begin().await?;
        // The user's row is locked first, as the purge does, and then the
        // pairing is read again: it may have gone while this waited.
        let which = (peer, id);
        let user_id = confirmable(&txn, which, confirmation, now, false)
            .await?
            .user_id;
        let user = user::Entity::find_by_id(user_id)
            .lock_exclusive()
            .one(&txn)
            .await?;
        let pairing = confirmable(&txn, which, confirmation, now, true).await?;
        if pairing.confirmed_at.is_some() {
            txn.commit().await?;
            self.of_peer(peer, id).await?;
            return Ok(());
        }
        let (Some(account_id), Some(account_name)) = (
            pairing.beam_account_id.clone(),
            pairing.beam_account_name.clone(),
        ) else {
            return Err(ConfirmError::Refused);
        };
        if !user.is_some_and(|user| user.is_active()) || linked(&txn, user_id, peer).await? {
            return Err(ConfirmError::Refused);
        }
        // A Beam account has one link, and its server says this is it.
        let replaced = Condition::all()
            .add(beam_link::Column::Peer.eq(peer))
            .add(beam_link::Column::BeamAccountId.eq(account_id.as_str()));
        end_and_tell(&txn, replaced).await?;
        beam_link::ActiveModel {
            id: Set(id),
            user_id: Set(user_id),
            peer: Set(peer.to_owned()),
            state: Set(LinkState::Active),
            beam_account_id: Set(account_id),
            beam_account_name: Set(account_name),
            ended_at: Set(None),
            created_at: NotSet,
            updated_at: NotSet,
        }
        .insert(&txn)
        .await?;
        let mut pairing = pairing.into_active_model();
        pairing.confirmed_at = Set(Some(now.into()));
        pairing.update(&txn).await?;
        txn.commit().await?;
        tracing::info!(%peer, link = %id, "linked an account to a Beam server");
        Ok(())
    }
}

/// Whether the user has an active link with `peer`.
async fn linked<C: ConnectionTrait>(db: &C, user_id: Uuid, peer: &str) -> Result<bool, DbErr> {
    let active = beam_link::Entity::find()
        .filter(beam_link::Column::UserId.eq(user_id))
        .filter(beam_link::Column::Peer.eq(peer))
        .filter(beam_link::Column::State.eq(LinkState::Active))
        .count(db)
        .await?;
    Ok(active > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, display_name: &str) -> LinkAccount {
        LinkAccount {
            id: id.to_owned(),
            display_name: display_name.to_owned(),
        }
    }

    #[test]
    fn an_account_a_peer_names_is_bounded_and_holds_no_control_characters() {
        let long = "é".repeat(MAX_ACCOUNT_TEXT);
        assert_eq!(cleaned(account(&long, "Ada")).unwrap().id, long);
        for wrong in ["", "a\0b", &format!("{long}é")] {
            assert!(cleaned(account(wrong, "Ada")).is_err(), "{wrong:?}");
        }
        let named = |name| cleaned(account("7", name)).unwrap().display_name;
        assert_eq!(named(" Ada\0\n L "), "Ada L");
        assert_eq!(named(" \t"), "7");
        assert_eq!(named(&format!("{long}é")), long);
    }
}
