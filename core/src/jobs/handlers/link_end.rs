//! Telling a Beam server that a link was ended here.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::jobs::{JobContext, JobError};
use crate::streaming::beam::Beam;
use crate::streaming::{ServiceError, ServiceLink, StreamingService};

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
    if ctx.peers.named(&payload.peer).is_none() {
        // Its requests are refused already, whatever it thinks of the link.
        tracing::info!(
            peer = %payload.peer, link = %payload.link,
            "a link ended with a Beam server that is no longer configured"
        );
        return Ok(());
    }
    let link = ServiceLink {
        id: payload.link,
        server: payload.peer.clone(),
    };
    match Beam::new(ctx.peers.clone()).end(&link).await {
        Ok(()) | Err(ServiceError::Ended) => Ok(()),
        Err(e) => Err(JobError::ExecutionFailed(format!(
            "{} was not told that a link ended: {e}",
            payload.peer
        ))),
    }
}
