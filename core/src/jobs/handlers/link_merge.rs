//! Telling a Beam server what its new link's user had watched already.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::jobs::{JobContext, JobError};
use crate::streaming::merge;

/// Only the database can fail it, so it is as good as never given up on.
pub const MAX_ATTEMPTS: i32 = 30 * 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkMergePayload {
    pub link: Uuid,
}

/// Queue everything, batch by batch. A run that was interrupted goes on after
/// the last batch.
pub async fn handle(ctx: &JobContext, payload: LinkMergePayload) -> Result<(), JobError> {
    while merge::next_batch(&ctx.db, payload.link).await? {}
    Ok(())
}
