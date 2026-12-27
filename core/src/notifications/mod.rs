//! Telling users about what happened, through what the administrator set up.
//!
//! The administrator configures Matrix, email, both or neither
//! ([`Channels`]); the addresses come from the identity provider at sign-in
//! ([`address`]). A user only switches events on and off ([`preferences`]),
//! so nothing a user types can steer a delivery.
//!
//! An event becomes rows in the outbox ([`outbox::enqueue`]), in the
//! transaction of the change that caused it. The job runner's
//! [`Dispatcher`] folds a user's waiting rows into one message, fixes its
//! text, and sends it until the channel takes it. Nothing waiting expires.

pub mod address;
pub mod channels;
pub mod dispatcher;
pub mod error;
pub mod event;
pub mod outbox;
pub mod preferences;

pub use channels::Channels;
pub use dispatcher::Dispatcher;
pub use error::{DeliveryFailure, FailureKind, SendError};
pub use event::NotificationEvent;
