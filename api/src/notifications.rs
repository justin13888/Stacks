//! What the caller is told about, and where.
//!
//! The administrator configures the channels and the identity provider names
//! the addresses, so all a caller sets is which events they hear about. The
//! administrator's own view of the channels is in [`crate::admin`].

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::{ChannelType, NotificationEventType};
use stacks_core::entity::user;
use stacks_core::notifications::address::{NoAddress, address_on};
use stacks_core::notifications::{Channels, preferences};

use crate::app::App;
use crate::problem::Internal;
use crate::security::{Caller, Reader, Writer};

/// What the caller is told about, and where.
#[derive(Tag)]
#[tag(
    name = "notifications",
    description = "Which events the caller hears about, and where the administrator's channels \
                   reach them."
)]
pub struct Notifications;

/// A way notifications are sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationChannelKind {
    /// A direct message from the server's Matrix bot.
    Matrix,
    /// An email from the server's mail account.
    Email,
}

impl From<ChannelType> for NotificationChannelKind {
    fn from(c: ChannelType) -> Self {
        match c {
            ChannelType::Matrix => Self::Matrix,
            ChannelType::Email => Self::Email,
        }
    }
}

/// Why a channel cannot reach the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoAddressReason {
    /// The identity provider named no usable address at the last sign-in.
    Missing,
    /// The identity provider has not verified the email address it named.
    Unverified,
}

/// A channel the administrator configured, as it concerns the caller.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct NotificationChannel {
    pub channel: NotificationChannelKind,
    /// Where it reaches the caller: a Matrix user id or an email address,
    /// from the identity provider. `null` when it cannot.
    pub address: Option<String>,
    /// Why `address` is `null`.
    pub no_address: Option<NoAddressReason>,
}

impl NotificationChannel {
    fn of(user: &user::Model, channel: ChannelType) -> Self {
        let address = address_on(user, channel);
        Self {
            channel: channel.into(),
            address: address.ok().map(str::to_owned),
            no_address: address.err().map(|why| match why {
                NoAddress::Missing => NoAddressReason::Missing,
                NoAddress::Unverified => NoAddressReason::Unverified,
            }),
        }
    }
}

/// Which events the caller hears about, on every channel that reaches them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct NotificationEvents {
    /// A new episode of a show the caller follows is out.
    pub new_episode: bool,
    /// An import the caller started has finished.
    pub import_completed: bool,
}

/// The caller's notifications.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct NotificationSettings {
    /// The channels the administrator configured. With none, nothing is
    /// sent, whatever `events` says.
    pub channels: Vec<NotificationChannel>,
    pub events: NotificationEvents,
}

/// Events to switch. Members left out are unchanged.
#[derive(Clone, Copy, Debug, Default, Schema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationEventsPatch {
    pub new_episode: Option<bool>,
    pub import_completed: Option<bool>,
}

/// A change to the caller's notifications.
#[derive(Clone, Copy, Debug, Default, Schema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationSettingsPatch {
    pub events: Option<NotificationEventsPatch>,
}

/// What reading or changing the settings can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum NotificationSettingsError {
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

async fn settings(
    db: &DatabaseConnection,
    channels: &Channels,
    user: &user::Model,
) -> Result<NotificationSettings, Internal> {
    let on = preferences::switched_on(db, user.id)
        .await
        .map_err(Internal::log)?;
    Ok(NotificationSettings {
        channels: channels
            .configured()
            .into_iter()
            .map(|c| NotificationChannel::of(user, c))
            .collect(),
        events: NotificationEvents {
            new_episode: on.contains(&NotificationEventType::NewEpisode),
            import_completed: on.contains(&NotificationEventType::ImportCompleted),
        },
    })
}

/// Read what the caller is told about, and where.
#[kynos::get("/notification-settings", operation_id = "getNotificationSettings")]
async fn get_settings(
    Auth(caller): Reader,
    Inject(db): Inject<DatabaseConnection>,
    Inject(channels): Inject<Arc<Channels>>,
) -> Result<Json<NotificationSettings>, NotificationSettingsError> {
    let caller = Caller::from(caller);
    Ok(Json(settings(&db, &channels, &caller.user).await?))
}

/// Switch events on or off for the caller.
#[kynos::patch("/notification-settings", operation_id = "updateNotificationSettings")]
async fn update_settings(
    Auth(caller): Writer,
    Inject(db): Inject<DatabaseConnection>,
    Inject(channels): Inject<Arc<Channels>>,
    Json(patch): Json<NotificationSettingsPatch>,
) -> Result<Json<NotificationSettings>, NotificationSettingsError> {
    let caller = Caller::from(caller);
    let events = patch.events.unwrap_or_default();
    let txn = db.begin().await.map_err(Internal::log)?;
    for (event, on) in [
        (NotificationEventType::NewEpisode, events.new_episode),
        (
            NotificationEventType::ImportCompleted,
            events.import_completed,
        ),
    ] {
        if let Some(on) = on {
            preferences::switch(&txn, caller.id(), event, on)
                .await
                .map_err(Internal::log)?;
        }
    }
    txn.commit().await.map_err(Internal::log)?;
    Ok(Json(settings(&db, &channels, &caller.user).await?))
}

pub(crate) fn group() -> Group<App> {
    Group::new("/")
        .tag::<Notifications>()
        .mount(kynos::routes![get_settings, update_settings])
}
