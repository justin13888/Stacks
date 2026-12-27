//! The channels the administrator configured, and how each one is doing.

pub mod email;
pub mod matrix;

use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::config::models::NotificationsConfig;
use crate::entity::enums::ChannelType;

pub use email::EmailChannel;
pub use matrix::MatrixChannel;

use super::error::{DeliveryFailure, FailureKind};

/// How long a server may take to accept a connection, and to answer one
/// request. Deliveries run inside the sequential job runner, so a server
/// that never answers must fail its delivery rather than hold every later
/// job back.
pub const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// The HTTP client deliveries go through, with the timeout it was built with.
///
/// It follows no redirect: one would carry the access token wherever the
/// answer pointed.
#[derive(Debug, Clone)]
pub struct DeliveryClient {
    pub(super) http: reqwest::Client,
    timeout: Duration,
}

impl DeliveryClient {
    /// A client whose connect and request timeouts are both `timeout`.
    pub fn with_timeout(timeout: Duration) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .connect_timeout(timeout)
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            timeout,
        })
    }

    /// The failure a transport error is. It carries reqwest's own message
    /// and its causes, without the URL.
    pub(super) fn failure(&self, e: reqwest::Error) -> DeliveryFailure {
        if e.is_timeout() {
            return DeliveryFailure::new(
                FailureKind::Timeout,
                format!(
                    "the server did not answer within {} seconds",
                    self.timeout.as_secs_f64()
                ),
            );
        }
        let e = e.without_url();
        let mut detail = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(cause) = source {
            detail.push_str(": ");
            detail.push_str(&cause.to_string());
            source = cause.source();
        }
        DeliveryFailure::new(FailureKind::Unreachable, detail)
    }
}

/// How a channel is doing, as this process last saw it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// Whether the server is reachable and lets Stacks send, as far as the
    /// last check and delivery show. `None` before the first check.
    pub up: Option<bool>,
    pub checked_at: Option<DateTime<Utc>>,
    /// Why it is not up.
    pub error: Option<String>,
    /// Failures in a row.
    pub(super) failures: i32,
    /// A send was refused for want of credentials. A check sends nothing, so
    /// one that passes does not show that is over; a delivery does.
    pub(super) send_refused: bool,
    /// Nothing is sent before this.
    pub(super) held_until: Option<DateTime<Utc>>,
}

/// Every channel the administrator configured: Matrix, email, both or
/// neither.
#[derive(Default)]
pub struct Channels {
    matrix: Option<MatrixChannel>,
    email: Option<EmailChannel>,
    matrix_health: Mutex<Health>,
    email_health: Mutex<Health>,
}

impl Channels {
    /// The channels `config` describes.
    ///
    /// # Errors
    ///
    /// When a setting cannot be used at all, such as a sender that is not an
    /// address; the message names the variable. Nothing is contacted.
    pub fn new(config: &NotificationsConfig) -> Result<Self, String> {
        Ok(Self {
            matrix: config.matrix.as_ref().map(MatrixChannel::new).transpose()?,
            email: config.smtp.as_ref().map(EmailChannel::new).transpose()?,
            ..Self::default()
        })
    }

    /// The channels that are configured, whether or not they work.
    pub fn configured(&self) -> Vec<ChannelType> {
        let matrix = self.matrix.as_ref().map(|_| ChannelType::Matrix);
        let email = self.email.as_ref().map(|_| ChannelType::Email);
        matrix.into_iter().chain(email).collect()
    }

    pub(super) fn matrix(&self) -> Option<&MatrixChannel> {
        self.matrix.as_ref()
    }

    pub(super) fn email(&self) -> Option<&EmailChannel> {
        self.email.as_ref()
    }

    /// Whether the server answers and takes Stacks' credentials. Nobody is
    /// sent anything.
    pub(super) async fn check(&self, channel: ChannelType) -> Result<(), DeliveryFailure> {
        match channel {
            ChannelType::Matrix => match &self.matrix {
                Some(matrix) => matrix.check().await,
                None => Ok(()),
            },
            ChannelType::Email => match &self.email {
                Some(email) => email.check().await,
                None => Ok(()),
            },
        }
    }

    /// How `channel` is doing.
    pub fn health(&self, channel: ChannelType) -> Health {
        self.with_health(channel, |h| h.clone())
    }

    pub(super) fn with_health<T>(
        &self,
        channel: ChannelType,
        f: impl FnOnce(&mut Health) -> T,
    ) -> T {
        let health = match channel {
            ChannelType::Matrix => &self.matrix_health,
            ChannelType::Email => &self.email_health,
        };
        // A poisoned lock still holds a whole `Health`.
        f(&mut health.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
