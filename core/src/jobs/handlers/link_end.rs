//! Telling a Beam server that a link was ended here.

use serde::{Deserialize, Serialize};
use stacks_link::ClientError;
use stacks_link::wire::EndLink;
use uuid::Uuid;

use crate::jobs::{JobContext, JobError};

/// How often a server that cannot be reached is tried. The backoff grows to
/// an hour, so this is about a month. A server that comes back later learns it
/// from the refusal of its next request on the link.
pub const MAX_ATTEMPTS: i32 = 30 * 24;

/// Names no user: it outlives the purge that queued it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkEndPayload {
    /// The administrator's name for the Beam server.
    pub peer: String,
    pub link: Uuid,
}

pub async fn handle(ctx: &JobContext, payload: LinkEndPayload) -> Result<(), JobError> {
    let Some(peer) = ctx.peers.named(&payload.peer) else {
        // Its requests are refused already, whatever it thinks of the link.
        tracing::info!(
            peer = %payload.peer, link = %payload.link,
            "a link ended with a Beam server that is no longer configured"
        );
        return Ok(());
    };
    let ended = EndLink { link: payload.link };
    match peer.client().end_link(&ended).await {
        Ok(()) | Err(ClientError::LinkEnded) => Ok(()),
        Err(e) => Err(JobError::ExecutionFailed(format!(
            "{} was not told that a link ended: {e}",
            payload.peer
        ))),
    }
}
