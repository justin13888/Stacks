//! The envelope every upstream request runs in: a slot from the provider's
//! limiter, its circuit breaker, the call deadline, retries, and the
//! outcome's classification, metrics and log line.
//!
//! This is the only place that sends anything to a provider, waits, or
//! retries. Every client call goes in as a closure that makes one request.

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use super::{CameoProvider, ProviderSettings, RetrySettings, TitleDetails};
use crate::media::breaker::{BreakerState, CallOutcome, CircuitBreaker};
use crate::media::error::{MetadataError, MetadataErrorKind, Operation, UnavailableCause};
use crate::media::id::{MediaId, MediaIdError, Provider};
use crate::media::pacer::{Limiter, Priority, Reported};

/// What the calls to one provider share, whoever they are for.
pub(super) struct Upstream {
    limiter: Limiter,
    breaker: CircuitBreaker,
    retry: RetrySettings,
    call_deadline: Duration,
    background_patience: Duration,
}

impl Upstream {
    pub(super) fn new(provider: Provider, settings: &ProviderSettings) -> Self {
        Self {
            limiter: Limiter::new(match provider {
                Provider::Tmdb => settings.tmdb_rate,
                Provider::AniList => settings.anilist_rate,
            }),
            breaker: CircuitBreaker::new(provider, settings.breaker),
            retry: settings.retry,
            call_deadline: settings.call_deadline,
            background_patience: settings.background_patience,
        }
    }

    /// How long the limiter holds background requests back, when that is
    /// noticeable.
    pub(super) fn pause(&self) -> Option<Duration> {
        self.limiter.pause()
    }

    /// Follow the rate a response's headers report.
    pub(super) fn observe(&self, reported: Reported) {
        self.limiter.observe(reported);
    }

    /// Send a request until it is answered, fails for good, or runs out of
    /// time.
    ///
    /// Each attempt takes a slot of its own. Waiting for one is Stacks' own
    /// queue, not the provider being slow, so it is outside the deadline and
    /// never ends in a `Timeout` that trips the breaker: a slot further away
    /// than the caller's patience is `RateLimited`, and nothing is sent. A
    /// background call waits out every refusal within its patience; one a
    /// person waits for is retried as often as any other failure.
    async fn send<T, Fut>(
        &self,
        priority: Priority,
        request: impl Fn() -> Fut,
    ) -> Result<T, MetadataErrorKind>
    where
        Fut: Future<Output = Result<T, MetadataErrorKind>>,
    {
        const CIRCUIT_OPEN: MetadataErrorKind =
            MetadataErrorKind::Unavailable(UnavailableCause::CircuitOpen);
        let give_up = Instant::now()
            + match priority {
                Priority::Interactive => self.call_deadline,
                Priority::Background => self.background_patience,
            };
        // What is left of the deadline once each attempt has had its share.
        let mut left = self.call_deadline;
        let mut retries = 0;
        // Whether the breaker let this call in and has not heard how it went.
        let mut admitted = false;
        loop {
            if !admitted && self.breaker.state() == BreakerState::Open {
                // Waiting for a slot only to be refused would be wasted.
                return Err(CIRCUIT_OPEN);
            }
            let patience = give_up.saturating_duration_since(Instant::now());
            let slot = match self.limiter.acquire(priority, patience).await {
                Ok(slot) => slot,
                Err(wait) => {
                    return Err(MetadataErrorKind::RateLimited {
                        retry_after: Some(wait),
                    });
                }
            };
            if !admitted && !self.breaker.try_acquire() {
                // Dropping the slot gives it back: nothing is sent.
                return Err(CIRCUIT_OPEN);
            }
            admitted = true;
            slot.used();

            let sent = Instant::now();
            let result = match tokio::time::timeout(left, request()).await {
                Ok(result) => result,
                Err(_) => Err(MetadataErrorKind::Unavailable(UnavailableCause::Timeout)),
            };
            left = left.saturating_sub(sent.elapsed());
            match &result {
                Err(MetadataErrorKind::RateLimited { retry_after }) => {
                    self.breaker.record(CallOutcome::Healthy);
                    admitted = false;
                    let wait = self.limiter.refused(*retry_after);
                    let again =
                        priority == Priority::Background || retries < self.retry.max_retries;
                    if !again {
                        return Err(MetadataErrorKind::RateLimited {
                            retry_after: Some(wait),
                        });
                    }
                    retries += 1;
                }
                Err(kind) if kind.trips_breaker() => {
                    let delay = backoff(self.retry, retries);
                    if retries >= self.retry.max_retries || delay >= left {
                        self.breaker.record(CallOutcome::Unhealthy);
                        return result;
                    }
                    left -= delay;
                    retries += 1;
                    tokio::time::sleep(delay).await;
                }
                _ => {
                    self.breaker.record(CallOutcome::Healthy);
                    self.limiter.accepted();
                    return result;
                }
            }
        }
    }
}

/// The delay before retry number `retries` (from 0) of a failed request.
fn backoff(retry: RetrySettings, retries: u32) -> Duration {
    retry
        .base_delay
        .saturating_mul(2u32.saturating_pow(retries))
        .min(retry.max_delay)
}

impl CameoProvider {
    /// The breaker state of one provider.
    pub fn circuit_state(&self, provider: Provider) -> BreakerState {
        self.upstream(provider).breaker.state()
    }

    pub(super) fn upstream(&self, provider: Provider) -> &Upstream {
        match provider {
            Provider::Tmdb => &self.tmdb_upstream,
            Provider::AniList => &self.anilist_upstream,
        }
    }

    /// Run one upstream call, where `request` makes one request each time it
    /// is called, then count, time and log its outcome.
    pub(super) async fn call<T, Fut>(
        &self,
        provider: Provider,
        operation: Operation,
        request: impl Fn() -> Fut,
    ) -> Result<T, MetadataError>
    where
        Fut: Future<Output = Result<T, MetadataErrorKind>>,
    {
        let start = Instant::now();
        let result = self.upstream(provider).send(self.priority, request).await;
        let outcome = match &result {
            Ok(_) => "ok",
            Err(kind) => kind.class(),
        };
        metrics::histogram!(
            "stacks_metadata_request_duration_seconds",
            "provider" => provider.as_str(),
            "operation" => operation.as_str(),
            "outcome" => outcome,
        )
        .record(start.elapsed().as_secs_f64());
        result.map_err(|kind| {
            let err = MetadataError::new(provider, operation, kind);
            report(&err);
            err
        })
    }

    /// The outcome of a request that adds to a title's details, or `None`
    /// when it failed: the title is complete without it, and
    /// [`call`](Self::call) has counted and logged the failure. A job's is an
    /// error when the provider only asks for patience: the job comes back
    /// once the limit allows, rather than store the title without it.
    pub(super) fn supplement<T>(
        &self,
        result: Result<T, MetadataError>,
    ) -> Result<Option<T>, MetadataError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e)
                if self.priority == Priority::Background
                    && matches!(e.kind, MetadataErrorKind::RateLimited { .. }) =>
            {
                Err(e)
            }
            Err(_) => Ok(None),
        }
    }
}

/// Count and log one classified failure.
fn report(err: &MetadataError) {
    metrics::counter!(
        "stacks_metadata_errors_total",
        "provider" => err.provider.as_str(),
        "operation" => err.operation.as_str(),
        "class" => err.class(),
    )
    .increment(1);
    let (provider, operation, class) = (err.provider.as_str(), err.operation.as_str(), err.class());
    match &err.kind {
        MetadataErrorKind::Misconfigured(msg) => {
            tracing::error!(provider, operation, class, message = %msg, "metadata request rejected; check the provider configuration");
        }
        MetadataErrorKind::BadUpstreamResponse(msg) => {
            tracing::warn!(provider, operation, class, body = %msg, "unusable metadata response");
        }
        MetadataErrorKind::Unavailable(_) | MetadataErrorKind::RateLimited { .. } => {
            tracing::warn!(provider, operation, class, error = %err, "metadata provider unavailable");
        }
        MetadataErrorKind::NotFound | MetadataErrorKind::Unsupported => {
            tracing::debug!(provider, operation, class, "metadata call returned no data");
        }
    }
}

/// An operation the provider lacks: nothing is sent.
pub(super) fn unsupported(provider: Provider, operation: Operation) -> MetadataError {
    let err = MetadataError::new(provider, operation, MetadataErrorKind::Unsupported);
    report(&err);
    err
}

/// A detail payload whose id does not map is an unusable response.
pub(super) fn map_title(
    id: &MediaId,
    mapped: Result<TitleDetails, MediaIdError>,
) -> Result<TitleDetails, MetadataError> {
    mapped.map_err(|e| {
        let err = MetadataError::new(
            id.provider,
            Operation::Details,
            MetadataErrorKind::BadUpstreamResponse(e.to_string()),
        );
        report(&err);
        err
    })
}
