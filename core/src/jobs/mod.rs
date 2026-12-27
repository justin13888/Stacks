pub mod error;
pub mod handlers;
pub mod repo;
pub mod runner;

use std::sync::Arc;

use crate::media::MetadataProvider;
use crate::notifications::Channels;
use sea_orm::DatabaseConnection;

pub use error::JobError;
pub use runner::JobRunner;

/// Shared dependencies passed into every job handler: the database, the
/// metadata provider (for content lookups), and the notification channels
/// the administrator configured (events are queued for each).
#[derive(Clone)]
pub struct JobContext {
    pub db: DatabaseConnection,
    pub metadata: Arc<dyn MetadataProvider>,
    pub channels: Arc<Channels>,
}

impl JobContext {
    /// A context with no notification channel;
    /// [`Self::with_channels`] adds the configured ones.
    pub fn new(db: DatabaseConnection, metadata: Arc<dyn MetadataProvider>) -> Self {
        Self {
            db,
            metadata,
            channels: Arc::default(),
        }
    }

    pub fn with_channels(mut self, channels: Arc<Channels>) -> Self {
        self.channels = channels;
        self
    }
}
