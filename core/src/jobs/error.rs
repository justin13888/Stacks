use std::time::Duration;

use thiserror::Error;

use crate::entity::enums::JobStatus;

#[derive(Debug, Error)]
pub enum JobError {
    #[error("job not found")]
    NotFound,
    #[error("unknown job type: {0}")]
    UnknownJobType(String),
    #[error("job execution failed: {0}")]
    ExecutionFailed(String),
    /// The job is not done and comes back later. A run that made progress
    /// starts the job's attempts afresh, so a long job that keeps advancing
    /// is never given up on, however many outages it meets.
    #[error("deferred: {reason}")]
    Deferred {
        reason: String,
        progressed: bool,
        /// When to come back, for a run that did not fail: it waits for a
        /// provider's rate limit, or gave other jobs their turn. It spends
        /// no attempt. `None` is an outage: the job backs off, and a run
        /// that made no progress spends one.
        resume_in: Option<Duration>,
    },
    /// Only a failed job can be retried: a pending or running one is still
    /// queued, and a completed one has nothing left to do.
    #[error("a {0} job cannot be retried; only a failed one can")]
    NotRetryable(JobStatus),
    #[error("max attempts exceeded")]
    MaxAttemptsExceeded,
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}
