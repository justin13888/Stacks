//! Checking a peer: fetch its public key, unsigned, and hold it to the
//! configured fingerprint.
//!
//! The answer's `Date` gives how far the two clocks are apart. That is what an
//! administrator has to know when every signed request is refused for its
//! time, so it cannot come from an accepted one.

use std::error::Error;
use std::time::Instant;

use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use reqwest::header::DATE;
use sea_orm::DatabaseConnection;
use stacks_link::client::{MAX_RESPONSE_LEN, REQUEST_TIMEOUT};
use stacks_link::wire::paths;
use stacks_link::{KeyError, PublicKey, PublicKeyDocument};

use super::{BeamPeer, CHECK_COOLDOWN, LastCheck, status};

/// Why a check failed, in words for the administrator. It quotes nothing the
/// peer sent.
#[derive(Debug, thiserror::Error)]
enum CheckError {
    #[error("the server did not answer within {} seconds", REQUEST_TIMEOUT.as_secs())]
    Timeout,
    #[error("the server could not be reached: {0}")]
    Unreachable(String),
    #[error("the server answered with status {0} instead of its link key")]
    Status(StatusCode),
    #[error("the server's answer is not a link key: is this the address of a Beam server?")]
    NotAKey,
    #[error("the server's key was not accepted: {0}")]
    WrongKey(KeyError),
}

impl CheckError {
    /// The `reason` it is counted under.
    fn label(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Unreachable(_) => "unreachable",
            Self::Status(_) => "status",
            Self::NotAKey => "not_a_key",
            Self::WrongKey(_) => "wrong_key",
        }
    }
}

impl From<reqwest::Error> for CheckError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            return Self::Timeout;
        }
        // The last cause is the one that says something ("connection
        // refused"); those above it only wrap it.
        let e = e.without_url();
        let mut cause: &dyn Error = &e;
        while let Some(deeper) = cause.source() {
            cause = deeper;
        }
        Self::Unreachable(cause.to_string())
    }
}

/// What a peer answered: its clock's difference in seconds, when the answer
/// said, and its key.
struct Answer {
    clock_difference: Option<i64>,
    key: Result<PublicKey, CheckError>,
}

impl BeamPeer {
    /// Whether the peer's key is known, checking the peer for it unless that
    /// was just done.
    pub(super) async fn has_key(&self, db: &DatabaseConnection) -> bool {
        let mut last = self.last_check.lock().await;
        let due = last.at.is_none_or(|at| at.elapsed() >= CHECK_COOLDOWN);
        if self.key.get().is_none() && due {
            self.check(db, &mut last).await;
        }
        self.key.get().is_some()
    }

    /// Check the peer, and record how it went.
    pub(super) async fn check(&self, db: &DatabaseConnection, last: &mut LastCheck) {
        // Before asking, because a caller who disconnects drops this future at
        // the `await`; and after, because an answer can take longer than the
        // cooldown.
        last.at = Some(Instant::now());
        let answer = self.ask().await;
        let now = Utc::now();
        last.at = Some(Instant::now());
        let name = self.name.clone();
        metrics::gauge!("stacks_peer_up", "peer" => name.clone()).set(if answer.key.is_ok() {
            1.0
        } else {
            0.0
        });
        if let Some(seconds) = answer.clock_difference {
            #[allow(clippy::cast_precision_loss)]
            metrics::gauge!("stacks_peer_clock_difference_seconds", "peer" => name.clone())
                .set(seconds as f64);
        }
        let error = match answer.key {
            Ok(key) => {
                // A key that matched the fingerprint once is the same key.
                let _ = self.key.set(key);
                self.count_contact(now);
                if last.error.take().is_some() {
                    tracing::info!(peer = %name, "the Beam server is back");
                }
                None
            }
            Err(e) => {
                metrics::counter!(
                    "stacks_peer_check_failures_total", "peer" => name.clone(), "reason" => e.label()
                )
                .increment(1);
                let error = e.to_string();
                if last.error.as_ref() != Some(&error) {
                    tracing::warn!(peer = %name, reason = %error, "the Beam server is not usable");
                    last.error = Some(error.clone());
                }
                Some(error)
            }
        };
        let outcome = status::Outcome {
            at: now,
            clock_difference: answer.clock_difference,
            error,
        };
        if let Err(e) = status::checked(db, &self.name, outcome).await {
            tracing::warn!(peer = %name, error = %e, "could not record the check of a Beam server");
        }
    }

    /// Note that the peer sent a request that was accepted.
    pub(super) async fn heard_from(&self, db: &DatabaseConnection) {
        let now = Utc::now();
        self.count_contact(now);
        if let Err(e) = status::heard_from(db, &self.name, now).await {
            tracing::warn!(peer = %self.name, error = %e, "could not record a contact");
        }
    }

    fn count_contact(&self, at: DateTime<Utc>) {
        #[allow(clippy::cast_precision_loss)]
        metrics::gauge!(
            "stacks_peer_last_contact_timestamp_seconds", "peer" => self.name.clone()
        )
        .set(at.timestamp() as f64);
    }

    async fn ask(&self) -> Answer {
        let mut url = self.server_address.as_url().clone();
        url.set_path(&format!("{}{}", paths::BEAM_PREFIX, paths::KEY));
        let asked = Utc::now();
        let response = match self.http.get(url).send().await {
            Ok(response) => response,
            Err(e) => {
                return Answer {
                    clock_difference: None,
                    key: Err(e.into()),
                };
            }
        };
        let clock_difference = response
            .headers()
            .get(DATE)
            .and_then(|date| date.to_str().ok())
            .and_then(|date| clock_difference(date, asked, Utc::now()));
        Answer {
            clock_difference,
            key: self.read_key(response).await,
        }
    }

    async fn read_key(&self, mut response: reqwest::Response) -> Result<PublicKey, CheckError> {
        if response.status() != StatusCode::OK {
            return Err(CheckError::Status(response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_RESPONSE_LEN {
                return Err(CheckError::NotAKey);
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<PublicKeyDocument>(&body)
            .map_err(|_| CheckError::NotAKey)?
            .accept(&self.fingerprint)
            .map_err(CheckError::WrongKey)
    }
}

/// How far ahead the clock that wrote `date` is, in seconds. It was read
/// between `asked` and `answered`, and shows whole seconds, so a difference
/// that either explains is none.
fn clock_difference(date: &str, asked: DateTime<Utc>, answered: DateTime<Utc>) -> Option<i64> {
    let theirs = DateTime::parse_from_rfc2822(date).ok()?.timestamp();
    let (earliest, latest) = (asked.timestamp(), answered.timestamp());
    Some(theirs - theirs.clamp(earliest, latest.max(earliest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_difference_is_what_the_round_trip_does_not_explain() {
        let at = |seconds: i64| DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap();
        let date = |seconds| at(seconds).format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let measured = |theirs| clock_difference(&date(theirs), at(0), at(3));
        assert_eq!(measured(0), Some(0));
        assert_eq!(measured(3), Some(0));
        assert_eq!(measured(45), Some(42));
        assert_eq!(measured(-40), Some(-40));
        // A clock set back between the two readings is no reason to panic.
        assert_eq!(clock_difference(&date(5), at(3), at(0)), Some(2));
        assert_eq!(clock_difference("yesterday", at(0), at(0)), None);
    }
}
