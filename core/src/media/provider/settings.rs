//! What [`CameoProvider`](super::CameoProvider) is tuned by: timeouts, the
//! retry policy, client-side rates and the circuit breaker.

use std::time::Duration;

use crate::media::breaker::BreakerConfig;

/// Retry tuning, applied by the call envelope to both providers. The delays
/// are for a 5xx or a transport failure; after a refusal for the rate, the
/// provider's limiter says when to go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrySettings {
    /// Retries after the first attempt (0 disables retrying).
    pub max_retries: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

/// A client-side request rate: at most `max_requests` per `per`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateSettings {
    pub max_requests: u32,
    pub per: Duration,
}

/// Everything [`CameoProvider`](super::CameoProvider) is tuned by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSettings {
    /// TCP + TLS connect timeout, per attempt.
    pub connect_timeout: Duration,
    /// Whole-request timeout (connect through body), per attempt.
    pub request_timeout: Duration,
    /// Deadline over one call including every retry. Waiting for the
    /// provider's limiter is outside it; a call a person waits for spends at
    /// most this long on that too.
    pub call_deadline: Duration,
    /// How long a background call waits for the provider's limiter, however
    /// many times it is refused, before it is given back to its job.
    pub background_patience: Duration,
    pub retry: RetrySettings,
    /// TMDB's whole budget, until its answers say otherwise.
    pub tmdb_rate: RateSettings,
    /// AniList's whole budget, for cameo's calls and Stacks' own queries,
    /// until its answers say otherwise: the limit they report is read as
    /// requests per this `per`.
    pub anilist_rate: RateSettings,
    pub breaker: BreakerConfig,
    /// TMDB base-URL override (tests point it at a mock server).
    pub tmdb_base_url: Option<String>,
    /// AniList GraphQL endpoint override.
    pub anilist_base_url: Option<String>,
    /// TMDB response language.
    pub tmdb_language: Option<String>,
}

/// The default AniList GraphQL endpoint.
pub const ANILIST_URL: &str = "https://graphql.anilist.co";

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(10),
            call_deadline: Duration::from_secs(25),
            background_patience: Duration::from_secs(300),
            retry: RetrySettings {
                max_retries: 2,
                base_delay: Duration::from_millis(250),
                max_delay: Duration::from_secs(2),
            },
            // TMDB documents about 40 requests per 10 seconds.
            tmdb_rate: RateSettings {
                max_requests: 40,
                per: Duration::from_secs(10),
            },
            // AniList documents 90 per minute and has long answered
            // `X-RateLimit-Limit: 30`. Starting low costs nothing: its first
            // answer to one of Stacks' own queries raises it.
            anilist_rate: RateSettings {
                max_requests: 30,
                per: Duration::from_secs(60),
            },
            breaker: BreakerConfig::default(),
            tmdb_base_url: None,
            anilist_base_url: None,
            tmdb_language: Some("en-US".to_owned()),
        }
    }
}

impl ProviderSettings {
    /// Defaults with the timeouts from configuration.
    pub fn from_config(config: &crate::config::models::CameoConfig) -> Self {
        Self {
            connect_timeout: Duration::from_secs(config.connect_timeout_secs.max(1)),
            request_timeout: Duration::from_secs(config.request_timeout_secs.max(1)),
            tmdb_base_url: config.tmdb_base_url.clone(),
            anilist_base_url: config.anilist_base_url.clone(),
            ..Self::default()
        }
    }
}
