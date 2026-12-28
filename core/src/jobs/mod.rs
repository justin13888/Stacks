pub mod error;
pub mod handlers;
pub mod repo;
pub mod runner;

use std::sync::Arc;

use crate::media::MetadataProvider;
use crate::notifications::Channels;
use crate::peers::Peers;
use sea_orm::DatabaseConnection;

pub use error::JobError;
pub use runner::JobRunner;

/// Shared dependencies passed into every job handler: the database, the
/// metadata provider (for content lookups), the notification channels
/// the administrator configured (events are queued for each), and the Beam
/// servers they named.
#[derive(Clone)]
pub struct JobContext {
    pub db: DatabaseConnection,
    pub metadata: Arc<dyn MetadataProvider>,
    pub channels: Arc<Channels>,
    pub peers: Arc<Peers>,
}

impl JobContext {
    /// A context with no notification channel and no Beam server;
    /// [`Self::with_channels`] and [`Self::with_peers`] add the configured
    /// ones.
    pub fn new(db: DatabaseConnection, metadata: Arc<dyn MetadataProvider>) -> Self {
        Self {
            db,
            metadata,
            channels: Arc::default(),
            peers: Arc::default(),
        }
    }

    pub fn with_channels(mut self, channels: Arc<Channels>) -> Self {
        self.channels = channels;
        self
    }

    pub fn with_peers(mut self, peers: Arc<Peers>) -> Self {
        self.peers = peers;
        self
    }
}
