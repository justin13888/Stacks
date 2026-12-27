use std::time::Duration;

use thiserror::Error;

/// What kind of failure stopped a delivery, as metrics count it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The server could not be reached at all.
    Unreachable,
    /// The server did not answer in time.
    Timeout,
    /// The server refused Stacks' credentials.
    Credentials,
    /// The server asked Stacks to slow down.
    RateLimited,
    /// The server failed, or asked for the message again later.
    Server,
    /// The server refused this message or its recipient.
    Refused,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Credentials => "credentials",
            Self::RateLimited => "rate_limited",
            Self::Server => "server",
            Self::Refused => "refused",
        }
    }
}

/// Why a delivery, or a check of a channel, failed.
///
/// `detail` is written to the log, the database and the admin page. It names
/// what was attempted and the status that came back, never a credential, an
/// address, or a word of the message or of the server's own prose.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{detail}")]
pub struct DeliveryFailure {
    pub kind: FailureKind,
    pub detail: String,
    /// How long the server asked to be left alone.
    pub retry_after: Option<Duration>,
}

impl DeliveryFailure {
    pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            retry_after: None,
        }
    }
}

/// A send that did not go through: the channel's failure, or the database's
/// (the Matrix channel keeps each user's room there).
#[derive(Debug, Error)]
pub enum SendError {
    #[error(transparent)]
    Delivery(#[from] DeliveryFailure),
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}
