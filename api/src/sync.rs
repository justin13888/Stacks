//! What linked Beam servers say was watched, and what they ask about. Each
//! operation is signed, like those of [`peers`](crate::peers).

use std::sync::Arc;

use kynos::middleware::catch_panic::Propagate;
use kynos::middleware::stack::Cons;
use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use stacks_core::entity::beam_link;
use stacks_core::links::{LinkRefusal, Links};
use stacks_core::media::MetadataProvider;
use stacks_core::peers::Peers;
use stacks_core::streaming::{ReceiveError, Receiver, beam, watched_states};
use stacks_link::wire::{LinkEventBatch, WatchStateQuery, WatchStates};
use uuid::Uuid;

use crate::app::App;
use crate::peers::{LinkRefused, Signatures, Signed};
use crate::problem::Internal;
use crate::security::SignedPeer;

/// Watch history shared with Beam servers.
#[derive(Tag)]
#[tag(
    name = "sync",
    description = "How linked Beam servers share what their users watched, signed with their link keys (docs/peer-protocol.md)."
)]
pub struct WatchSync;

/// What an operation on a link can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum SyncError {
    #[error(transparent)]
    #[problem(transparent)]
    Link(#[from] LinkRefused),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<LinkRefusal> for SyncError {
    fn from(e: LinkRefusal) -> Self {
        match e {
            LinkRefusal::Ended => LinkRefused::LinkEnded.into(),
            LinkRefusal::Suspended => LinkRefused::LinkSuspended.into(),
            LinkRefusal::Db(e) => Internal::log(e).into(),
        }
    }
}

impl From<ReceiveError> for SyncError {
    fn from(e: ReceiveError) -> Self {
        match e {
            ReceiveError::Refused(e) => e.into(),
            e => Internal::log(e).into(),
        }
    }
}

/// The link a request is about, which has to be the caller's own.
async fn link(
    db: &DatabaseConnection,
    peers: Arc<Peers>,
    peer: &str,
    id: Uuid,
) -> Result<beam_link::Model, SyncError> {
    Ok(Links::new(db.clone(), peers).of_peer(peer, id).await?)
}

/// Take what a linked user watched, unwatched and stopped in on the Beam server.
///
/// Success means every event was dealt with for good: applied, held because
/// its title matches nothing exactly, or dropped. After anything else the
/// caller sends the whole batch again, and an event that was already taken
/// changes nothing.
#[kynos::post("/peer/events", operation_id = "deliverPeerEvents")]
async fn deliver_peer_events(
    Auth(_head): SignedPeer,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Signed {
        peer,
        body: Json(batch),
    }: Signed<Json<LinkEventBatch>>,
) -> Result<NoContent, SyncError> {
    let link = link(&db, peers, &peer, batch.link).await?;
    let changes = batch.events.into_iter().filter_map(beam::received);
    Receiver::new(db, metadata)
        .receive(&link, changes.collect())
        .await?;
    Ok(NoContent)
}

/// Read what a linked user has watched of up to 100 movies and episodes.
///
/// A title Stacks knows nothing about for that user is absent. One that was
/// unwatched, or only started, has no plays.
#[kynos::post("/peer/watch-states", operation_id = "queryPeerWatchStates")]
async fn query_peer_watch_states(
    Auth(_head): SignedPeer,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Signed {
        peer,
        body: Json(query),
    }: Signed<Json<WatchStateQuery>>,
) -> Result<Json<WatchStates>, SyncError> {
    let link = link(&db, peers, &peer, query.link).await?;
    let (indices, titles): (Vec<usize>, Vec<_>) = query
        .titles
        .into_iter()
        .enumerate()
        .filter_map(|(index, title)| Some((index, beam::title(title)?)))
        .unzip();
    let states = watched_states(&db, link.user_id, &titles)
        .await
        .map_err(Internal::log)?;
    let states = indices.into_iter().zip(states);
    Ok(Json(WatchStates {
        states: states
            .filter_map(|(index, state)| Some(beam::wire_state(index, &state?)))
            .collect(),
    }))
}

pub(crate) fn group() -> Group<App, Propagate, Cons<Signatures, ()>> {
    Group::new("/")
        .tag::<WatchSync>()
        .intercept(Signatures)
        .mount(kynos::routes![deliver_peer_events, query_peer_watch_states])
}
