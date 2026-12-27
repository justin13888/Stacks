use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::enums::ImportStatus;
use crate::import_export::ImportPipeline;
use crate::import_export::import::pipeline::Pause;
use crate::jobs::{JobContext, JobError};

/// Payload for an `import` job. The uploaded file itself lives on the
/// `imports` row ([`crate::import_export::import::pipeline::submit`]).
#[derive(Debug, Serialize, Deserialize)]
pub struct ImportPayload {
    pub import_id: Uuid,
}

/// The runner gave up on an `import` job (its attempts are spent, or a
/// worker abandoned it on its last one): fail the import it was running, so
/// it does not sit `pending` saying it will retry.
pub async fn give_up(ctx: &JobContext, payload: Option<&serde_json::Value>, why: &str) {
    let Some(p) = payload
        .cloned()
        .and_then(|v| serde_json::from_value::<ImportPayload>(v).ok())
    else {
        return;
    };
    if let Err(e) = crate::import_export::import::pipeline::give_up(&ctx.db, p.import_id, why).await
    {
        tracing::error!(import_id = %p.import_id, error = %e, "could not fail an abandoned import");
    }
}

/// Match the import's rows. The run that reads the last one leaves a plan for
/// its owner to adopt, and queues its notification in the same transaction.
///
/// An import with rows still waiting for the metadata provider is not done:
/// the job answers [`JobError::Deferred`], so the runner reschedules it, and
/// the next run picks up exactly the waiting rows. Only an outage in which
/// the run settled no row spends an attempt; waiting for a rate limit, or
/// letting other jobs have a turn, does not. An import whose stored file no longer parses
/// is failed for good, with no notification.
pub async fn handle(ctx: &JobContext, payload: ImportPayload) -> Result<(), JobError> {
    let pipeline = ImportPipeline::new(ctx.db.clone(), ctx.metadata.clone())
        .notifying(ctx.channels.configured());
    let run = pipeline
        .run(payload.import_id)
        .await
        .map_err(|e| JobError::ExecutionFailed(format!("import run: {e}")))?;
    let report = run.counts;
    match run.status {
        ImportStatus::Failed => {
            tracing::warn!(
                import_id = %payload.import_id,
                "import failed: its stored file no longer parses"
            );
            return Ok(());
        }
        ImportStatus::Pending => {
            let reason = run
                .paused
                .map_or_else(|| "rows are waiting".to_owned(), |p| p.to_string());
            tracing::info!(
                import_id = %payload.import_id,
                waiting = report.pending_retry,
                settled = run.settled,
                %reason,
                "import paused"
            );
            return Err(JobError::Deferred {
                reason: format!("{} rows left: {reason}", report.pending_retry),
                progressed: run.settled > 0,
                resume_in: run.paused.and_then(Pause::resume_in),
            });
        }
        ImportStatus::Planned
        | ImportStatus::Adopted
        | ImportStatus::Discarded
        | ImportStatus::Running => {}
    }
    tracing::info!(
        import_id = %payload.import_id,
        total = report.total,
        status = %run.status,
        matched = report.matched,
        unmatched = report.unmatched,
        failed = report.failed,
        "import job complete"
    );
    Ok(())
}
