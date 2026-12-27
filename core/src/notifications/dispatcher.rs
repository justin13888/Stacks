//! Sending what the outbox holds.
//!
//! The job runner makes one [`Dispatcher::pass`] on every tick, rather than
//! queueing a job: a job a crashed worker leaves `running` blocks its kind
//! for hours, while a batch it leaves claimed comes back after [`LEASE`].
//!
//! A pass first checks that a channel with something to send answers and
//! takes Stacks' credentials. While it does not, nothing is claimed, so the
//! alerts of an outage stay unbatched and go out as one message per user
//! when it is over.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use sea_orm::{DatabaseConnection, DbErr, EntityTrait};
use tokio_util::sync::CancellationToken;

use super::address::address_on;
use super::channels::{Channels, Health};
use super::error::{DeliveryFailure, FailureKind, SendError};
use super::outbox;
use crate::entity::enums::ChannelType;
use crate::entity::{notification_batch, user};
use crate::jobs::runner::backoff_for;

/// How long one attempt may take in all.
const ATTEMPT: Duration = Duration::from_secs(60);

/// How long a claimed batch is left to the worker that claimed it. Longer
/// than [`ATTEMPT`], so no other worker sends it at the same time.
const LEASE: TimeDelta = TimeDelta::minutes(2);

/// Messages sent per channel and pass, so jobs get their turn.
const PER_PASS: usize = 20;

/// The longest a channel that failed is left alone, unless it asked for
/// more: an outage is noticed to be over this soon.
const MAX_HOLD: TimeDelta = TimeDelta::minutes(10);

/// How long to leave a server that asked for time without saying how much.
const UNNAMED_WAIT: Duration = Duration::from_secs(60);

/// The longest a server may ask to be left alone.
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Sends the outbox through the configured [`Channels`].
#[derive(Clone)]
pub struct Dispatcher {
    db: DatabaseConnection,
    channels: Arc<Channels>,
}

/// The time as a pass goes on, which can take minutes: a lease counted from
/// the pass's start would be over before the last message is sent.
struct Clock {
    began_at: DateTime<Utc>,
    began: Instant,
}

impl Clock {
    fn now(&self) -> DateTime<Utc> {
        self.began_at + self.began.elapsed()
    }
}

/// What came of one claimed batch.
enum Attempt {
    Delivered,
    /// This message did not get through, but others may.
    Failed,
    /// The channel as a whole is in trouble: stop using it for now.
    ChannelDown,
    /// Shutdown interrupted it.
    Stopped,
}

impl Dispatcher {
    pub fn new(db: DatabaseConnection, channels: Arc<Channels>) -> Self {
        Self { db, channels }
    }

    /// Check every configured channel, whatever is waiting: at startup, so
    /// wrong credentials are reported then rather than with the first alert.
    pub async fn check_all(&self, now: DateTime<Utc>) {
        for channel in self.channels.configured() {
            if self.check(channel, now).await {
                tracing::info!(%channel, "notification channel is ready");
            }
        }
    }

    /// Send what is due at `now` on every configured channel, until nothing
    /// is, a channel fails, or `shutdown` is cancelled. Returns how many
    /// messages were delivered.
    pub async fn pass(
        &self,
        now: DateTime<Utc>,
        shutdown: &CancellationToken,
    ) -> Result<u64, DbErr> {
        let clock = Clock {
            began_at: now,
            began: Instant::now(),
        };
        let mut delivered = 0;
        for channel in self.channels.configured() {
            let sent = self.pass_on(channel, &clock, shutdown).await;
            // A failed count is no reason to leave the other channel unsent.
            match outbox::backlog(&self.db, channel).await {
                #[allow(clippy::cast_precision_loss)]
                Ok(backlog) => metrics::gauge!(
                    "stacks_notifications_waiting", "channel" => channel.as_str()
                )
                .set(backlog.waiting as f64),
                Err(e) => {
                    tracing::warn!(%channel, error = %e, "could not count waiting notifications");
                }
            }
            delivered += sent?;
        }
        Ok(delivered)
    }

    async fn pass_on(
        &self,
        channel: ChannelType,
        clock: &Clock,
        shutdown: &CancellationToken,
    ) -> Result<u64, DbErr> {
        let health = self.channels.health(channel);
        if health.held_until.is_some_and(|until| until > clock.now()) {
            return Ok(0);
        }
        let due = outbox::has_due(&self.db, channel, clock.now()).await?;
        // A channel that was down is checked again even with nothing to
        // send, so the admin page says when it is back; not one a check
        // cannot show to be.
        if !due && (health.up != Some(false) || health.send_refused) {
            return Ok(0);
        }
        let up = tokio::select! {
            up = self.check(channel, clock.now()) => up,
            () = shutdown.cancelled() => return Ok(0),
        };
        if !up || !due {
            return Ok(0);
        }
        let mut delivered = 0;
        for _ in 0..PER_PASS {
            if shutdown.is_cancelled() {
                break;
            }
            let Some(batch) = outbox::claim(&self.db, channel, clock.now(), LEASE).await? else {
                break;
            };
            match self.attempt(channel, &batch, clock, shutdown).await? {
                Attempt::Delivered => delivered += 1,
                Attempt::Failed => {}
                Attempt::ChannelDown | Attempt::Stopped => break,
            }
        }
        Ok(delivered)
    }

    /// Send one claimed batch and record what came of it.
    async fn attempt(
        &self,
        channel: ChannelType,
        batch: &notification_batch::Model,
        clock: &Clock,
        shutdown: &CancellationToken,
    ) -> Result<Attempt, DbErr> {
        let sent = tokio::select! {
            sent = tokio::time::timeout(ATTEMPT, self.send(channel, batch)) => sent,
            () = shutdown.cancelled() => {
                outbox::release(&self.db, batch.id, clock.now()).await?;
                return Ok(Attempt::Stopped);
            }
        };
        let failure = match sent {
            Ok(Ok(())) => {
                outbox::delivered(&self.db, batch.id, clock.now()).await?;
                self.recovered(channel, clock.now());
                metrics::counter!(
                    "stacks_notifications_delivered_total", "channel" => channel.as_str()
                )
                .increment(1);
                tracing::info!(%channel, batch_id = %batch.id, "notification delivered");
                return Ok(Attempt::Delivered);
            }
            Ok(Err(SendError::Delivery(failure))) => failure,
            Ok(Err(SendError::Db(e))) => return Err(e),
            Err(_) => DeliveryFailure::new(
                FailureKind::Timeout,
                format!("the attempt took longer than {} seconds", ATTEMPT.as_secs()),
            ),
        };
        count_failure(channel, failure.kind);
        let mut retry_at = clock.now() + TimeDelta::seconds(backoff_for(batch.attempts));
        // A server in trouble says so to everyone; one that only fails for
        // this user must not hold the others up. The check tells them apart.
        let down = match failure.kind {
            FailureKind::RateLimited | FailureKind::Credentials => {
                self.hold(channel, clock.now(), &failure);
                if failure.kind == FailureKind::Credentials {
                    self.channels
                        .with_health(channel, |h| h.send_refused = true);
                }
                true
            }
            FailureKind::Refused => false,
            FailureKind::Unreachable | FailureKind::Timeout | FailureKind::Server => {
                !self.check(channel, clock.now()).await
            }
        };
        if down && let Some(until) = self.channels.health(channel).held_until {
            // An outage is not this message's fault: it goes first when the
            // channel is back. A rate limit, or a refusal the check does not
            // run into, may be, so it waits its own turn out too rather than
            // fail ahead of everyone each time.
            retry_at = match failure.kind {
                FailureKind::RateLimited | FailureKind::Credentials => retry_at.max(until),
                _ => until,
            };
        }
        // Whatever else is known, never before the server said.
        if let Some(asked) = asked_for(&failure) {
            retry_at = retry_at.max(clock.now() + asked);
        }
        tracing::error!(
            %channel,
            batch_id = %batch.id,
            attempts = batch.attempts,
            %retry_at,
            error = %failure,
            "notification delivery failed"
        );
        outbox::failed(&self.db, batch.id, clock.now(), retry_at, &failure.detail).await?;
        Ok(if down {
            Attempt::ChannelDown
        } else {
            Attempt::Failed
        })
    }

    /// Send `batch` to the address its user has now.
    async fn send(
        &self,
        channel: ChannelType,
        batch: &notification_batch::Model,
    ) -> Result<(), SendError> {
        let nowhere = || {
            DeliveryFailure::new(
                FailureKind::Refused,
                "the user has no address on this channel",
            )
        };
        let user = user::Entity::find_by_id(batch.user_id)
            .one(&self.db)
            .await?
            .ok_or_else(nowhere)?;
        let address = address_on(&user, channel).map_err(|_| nowhere())?;
        match channel {
            ChannelType::Matrix => {
                let matrix = self.channels.matrix().ok_or_else(nowhere)?;
                matrix
                    .send(
                        &self.db,
                        batch.id,
                        user.id,
                        address,
                        &batch.title,
                        &batch.body,
                    )
                    .await
            }
            ChannelType::Email => {
                let email = self.channels.email().ok_or_else(nowhere)?;
                Ok(email
                    .send(
                        batch.id,
                        batch.created_at.to_utc(),
                        address,
                        &batch.title,
                        &batch.body,
                    )
                    .await?)
            }
        }
    }

    /// Check `channel` and record how it is. Returns whether it answers and
    /// takes Stacks' credentials, so whether sending is worth trying. That
    /// does not end a trouble only sending ran into: see [`Self::recovered`].
    async fn check(&self, channel: ChannelType, now: DateTime<Utc>) -> bool {
        match self.channels.check(channel).await {
            Ok(()) => {
                if !self.channels.health(channel).send_refused {
                    self.recovered(channel, now);
                }
                true
            }
            Err(failure) => {
                count_failure(channel, failure.kind);
                let until = self.hold(channel, now, &failure);
                tracing::error!(
                    %channel,
                    retry_at = %until,
                    error = %failure,
                    "notification channel is not working"
                );
                false
            }
        }
    }

    /// Record that `channel` works, and forget the failures before.
    fn recovered(&self, channel: ChannelType, now: DateTime<Utc>) {
        let was_down = self.channels.with_health(channel, |h| {
            let was_down = h.up == Some(false);
            *h = Health {
                up: Some(true),
                checked_at: Some(now),
                ..Default::default()
            };
            was_down
        });
        up_gauge(channel, true);
        if was_down {
            tracing::info!(%channel, "notification channel is back");
        }
    }

    /// Leave `channel` alone for as long as its server asked, or for longer
    /// the more often it failed in a row. Returns until when.
    fn hold(
        &self,
        channel: ChannelType,
        now: DateTime<Utc>,
        failure: &DeliveryFailure,
    ) -> DateTime<Utc> {
        up_gauge(channel, false);
        self.channels.with_health(channel, |h| {
            h.up = Some(false);
            h.checked_at = Some(now);
            h.error = Some(failure.detail.clone());
            h.failures = h.failures.saturating_add(1);
            let until = now
                + asked_for(failure)
                    .unwrap_or_else(|| TimeDelta::seconds(backoff_for(h.failures)).min(MAX_HOLD));
            h.held_until = Some(until);
            until
        })
    }
}

/// How long the server asked to be left alone, up to [`MAX_WAIT`]; `None`
/// when it did not ask.
fn asked_for(failure: &DeliveryFailure) -> Option<TimeDelta> {
    let asked = failure
        .retry_after
        .or((failure.kind == FailureKind::RateLimited).then_some(UNNAMED_WAIT))?;
    // Rounded up: never back before the server said.
    let secs = asked.min(MAX_WAIT).as_millis().div_ceil(1000).max(1);
    Some(TimeDelta::seconds(i64::try_from(secs).unwrap_or(i64::MAX)))
}

fn count_failure(channel: ChannelType, kind: FailureKind) {
    metrics::counter!(
        "stacks_notification_failures_total",
        "channel" => channel.as_str(),
        "reason" => kind.as_str(),
    )
    .increment(1);
}

fn up_gauge(channel: ChannelType, up: bool) {
    metrics::gauge!("stacks_notification_channel_up", "channel" => channel.as_str())
        .set(f64::from(u8::from(up)));
}
