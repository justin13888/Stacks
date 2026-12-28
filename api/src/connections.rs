//! Linking the caller's account to accounts on the Beam servers the
//! administrator connected, and ending those links.
//!
//! What the Beam servers themselves call is in [`peers`](crate::peers).

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::entity::beam_link;
use stacks_core::entity::enums::LinkState;
use stacks_core::links::pairing::PairingError;
use stacks_core::links::{EndError, Links};
use stacks_core::peers::Peers;
use stacks_link::Token;
use uuid::Uuid;

use crate::app::App;
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::Internal;
use crate::security::SignedIn;

/// The caller's links with Beam servers.
#[derive(Tag)]
#[tag(
    name = "connections",
    description = "The caller's links with accounts on the Beam servers the administrator connected."
)]
pub struct Connections;

/// Whether a link is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Active,
    /// The administrator no longer names the Beam server, so nothing is
    /// exchanged with it.
    ServerRemoved,
    /// Ended, from either side. What was exchanged before stays.
    Ended,
}

/// A link between the caller's account and one on a Beam server.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct Connection {
    pub id: Uuid,
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The name of the account there, when it was linked.
    pub beam_account: String,
    pub state: ConnectionState,
    pub connected_at: jiff::Timestamp,
    /// When the link ended; `null` while it has not.
    pub ended_at: Option<jiff::Timestamp>,
}

impl Connection {
    fn new(link: beam_link::Model, peers: &Peers) -> Self {
        let state = match link.state {
            LinkState::Ended => ConnectionState::Ended,
            LinkState::Active if peers.named(&link.peer).is_none() => {
                ConnectionState::ServerRemoved
            }
            LinkState::Active => ConnectionState::Active,
        };
        Self {
            id: link.id,
            server: link.peer,
            beam_account: link.beam_account_name,
            state,
            connected_at: crate::temporal::timestamp(link.created_at),
            ended_at: link.ended_at.map(crate::temporal::timestamp),
        }
    }
}

/// What `/connections/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ConnectionPath {
    pub id: Uuid,
}

/// What a Beam server sent the browser here with.
#[derive(Debug, Schema, Serialize, Deserialize)]
pub struct PairingCode {
    /// The fingerprint of the Beam server's key.
    pub server: String,
    /// The single-use code, a secret.
    pub code: Token,
}

/// A pairing the caller may approve.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct PairingOffer {
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The name of the account there that asked to be linked.
    pub beam_account: String,
    /// Where to send the browser when the caller cancels.
    pub cancel_url: String,
}

/// An approved pairing. There is no link before the browser has been back at
/// the Beam server.
#[derive(Clone, PartialEq, Schema, Serialize, Deserialize)]
pub struct ApprovedPairing {
    /// Where to send the browser now. It holds a single-use secret.
    pub continue_url: String,
}

/// What listing the links can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ListConnectionsError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What ending a link can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum DeleteConnectionError {
    /// The caller has no link with that id.
    #[error("no connection of yours has that id")]
    #[problem(status = 404, title = "Connection not found")]
    ConnectionNotFound,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What a pairing can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum PairingFailure {
    /// No Beam server with that key is configured.
    #[error("this server is not connected to that Beam server; its administrator can do that")]
    #[problem(status = 404, title = "Beam server not found")]
    BeamServerNotFound,
    /// The code is unknown, expired or used. Which of them is not said.
    #[error("the request to connect has expired or was used already; start again in Beam")]
    #[problem(status = 404, title = "Pairing refused")]
    PairingRefused,
    /// The caller has a link with that Beam server.
    #[error("your account is connected to that Beam server already; disconnect it first")]
    #[problem(status = 409, title = "Already connected")]
    AlreadyConnected,
    /// The Beam server could not be reached, or answered unusably.
    #[error("the Beam server did not answer as expected; try again in a moment")]
    #[problem(status = 502, title = "Beam server unavailable")]
    BeamServerUnavailable,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<PairingError> for PairingFailure {
    fn from(e: PairingError) -> Self {
        match e {
            PairingError::UnknownServer => Self::BeamServerNotFound,
            PairingError::Refused => Self::PairingRefused,
            PairingError::AlreadyLinked => Self::AlreadyConnected,
            PairingError::Unavailable(cause) => {
                tracing::warn!(%cause, "a Beam server failed a pairing");
                Self::BeamServerUnavailable
            }
            e @ (PairingError::Token(_) | PairingError::Db(_)) => Internal::log(e).into(),
        }
    }
}

/// List the caller's links with Beam servers, newest first.
///
/// There is one for each server: the active one, or else the one that ended
/// last.
#[kynos::get("/connections", operation_id = "listConnections")]
async fn list_connections(
    Auth(caller): SignedIn,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<Json<Page<Connection>>, ListConnectionsError> {
    let links = Links::new(db, peers.clone())
        .of_user(caller.id())
        .await
        .map_err(Internal::log)?;
    let page = page::by_id_desc(links, |link| link.id, &params)?;
    Ok(Json(page.map(|link| Connection::new(link, &peers))))
}

/// End a link with a Beam server.
///
/// Nothing is exchanged from then on, in either direction, and the Beam server
/// is told as soon as it can be reached. What was exchanged before stays.
/// Ending a link that has ended changes nothing.
#[kynos::delete("/connections/{id}", operation_id = "deleteConnection")]
async fn delete_connection(
    Auth(caller): SignedIn,
    Path(path): Path<ConnectionPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<NoContent, DeleteConnectionError> {
    Links::new(db, peers)
        .end_by_user(caller.id(), path.id)
        .await
        .map_err(|e| match e {
            EndError::NotFound => DeleteConnectionError::ConnectionNotFound,
            EndError::Db(e) => Internal::log(e).into(),
        })?;
    Ok(NoContent)
}

/// Ask a Beam server whose pairing code this is, without spending it.
#[kynos::post("/connections/pairings/lookup", operation_id = "lookUpPairing")]
async fn look_up_pairing(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Json(pairing): Json<PairingCode>,
) -> Result<Json<PairingOffer>, PairingFailure> {
    let offer = Links::new(db, peers)
        .look_up(caller.id(), &pairing.server, pairing.code)
        .await?;
    Ok(Json(PairingOffer {
        server: offer.server,
        beam_account: offer.beam_account,
        cancel_url: offer.cancel_url,
    }))
}

/// Approve linking the caller's account to the Beam account a code is for.
///
/// This spends the code. The link is made once the browser is back at the Beam
/// server, in the session that began there.
#[kynos::post("/connections/pairings/approve", operation_id = "approvePairing")]
async fn approve_pairing(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Json(pairing): Json<PairingCode>,
) -> Result<Json<ApprovedPairing>, PairingFailure> {
    let continue_url = Links::new(db, peers)
        .approve(&caller.user, &pairing.server, pairing.code)
        .await?;
    Ok(Json(ApprovedPairing { continue_url }))
}

pub(crate) fn group() -> Group<App> {
    Group::new("/").tag::<Connections>().mount(kynos::routes![
        list_connections,
        delete_connection,
        look_up_pairing,
        approve_pairing
    ])
}
