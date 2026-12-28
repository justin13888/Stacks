//! The Beam servers the administrator named, and nothing else that calls.
//!
//! `docs/peer-protocol.md` is the protocol, and `stacks-link` the shared part
//! of it. Here is this server's side: which peers there are ([`Peers`]), the
//! keys they are recognised by, the nonces they have spent ([`nonces`]) and
//! how each one is doing ([`status`]).
//!
//! A peer that is down, or that answers with another key, is recorded and
//! tried again. It never stops Stacks from starting or serving.

mod check;
pub mod nonces;
pub mod status;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use jiff::Timestamp;
use reqwest::header::HeaderMap;
use sea_orm::DatabaseConnection;
use stacks_link::client::{AddressError, CONNECT_TIMEOUT, REQUEST_TIMEOUT};
use stacks_link::signature::RequestHead;
use stacks_link::verify::PendingRequest;
use stacks_link::{
    BeamServer, Client, Fingerprint, PeerAddress, PublicKey, SecretKey, Verifier, VerifyError,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::models::{BeamServerConfig, LinkConfig};
use nonces::NonceTable;

/// How often [`Peers::watch`] checks every peer.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// How long after a check a request may ask for another one. A stranger can
/// claim to be a peer whose key is not known yet, and must not make this
/// server call that peer each time.
pub const CHECK_COOLDOWN: Duration = Duration::from_secs(10);

/// The longest name a peer may have.
const MAX_NAME: usize = 100;

/// This server's link key and the peers it accepts.
#[derive(Default)]
pub struct Peers {
    key: Option<Arc<SecretKey>>,
    servers: Vec<BeamPeer>,
}

/// A Beam server the administrator named.
pub struct BeamPeer {
    name: String,
    address: PeerAddress,
    server_address: PeerAddress,
    fingerprint: Fingerprint,
    http: reqwest::Client,
    client: Client<BeamServer>,
    /// Fetched from the peer, and only ever the one the fingerprint names.
    key: OnceLock<PublicKey>,
    last_check: Mutex<LastCheck>,
}

#[derive(Default)]
struct LastCheck {
    at: Option<Instant>,
    /// Why the peer is down, so that an outage is logged once.
    error: Option<String>,
}

/// Why a peer's request was not accepted. Safe to log and to answer with.
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("this server has no link key")]
    NotConfigured,
    #[error(transparent)]
    Signature(VerifyError),
    #[error("the key of the peer that signed the request could not be fetched yet")]
    KeyUnavailable,
}

impl Refusal {
    /// Whether the request itself may be fine, so that the peer should send it
    /// again later.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Self::KeyUnavailable | Self::Signature(VerifyError::NonceStore(_))
        )
    }

    /// The `reason` it is counted under.
    fn label(&self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::KeyUnavailable => "key_unavailable",
            Self::Signature(e) => match e {
                VerifyError::MissingHeader(_)
                | VerifyError::MalformedHeader(_)
                | VerifyError::MissingSignature(_)
                | VerifyError::MismatchedSignatures
                | VerifyError::UnsupportedProtocol
                | VerifyError::InvalidLifetime => "malformed",
                VerifyError::WrongReceiver => "wrong_receiver",
                VerifyError::NotYetValid | VerifyError::Expired => "clock",
                VerifyError::UnknownPeer => "unknown_peer",
                VerifyError::InvalidSignature(_) => "invalid_signature",
                VerifyError::BodyMismatch => "body_mismatch",
                VerifyError::Replayed => "replayed",
                VerifyError::NonceStore(_) => "nonce_store",
            },
        }
    }

    /// Log and count it. Nobody is named: until both signatures verify,
    /// whoever sent the request only claims to be a peer.
    fn noted(self) -> Self {
        metrics::counter!("stacks_peer_requests_refused_total", "reason" => self.label())
            .increment(1);
        if let Self::Signature(VerifyError::NonceStore(e)) = &self {
            tracing::error!(error = %e, "could not record a peer's nonce");
        } else {
            tracing::info!(reason = %self, "refused a peer request");
        }
        self
    }
}

impl From<VerifyError> for Refusal {
    fn from(e: VerifyError) -> Self {
        Self::Signature(e)
    }
}

impl BeamPeer {
    fn new(
        config: &BeamServerConfig,
        own: &Arc<SecretKey>,
        http: &reqwest::Client,
    ) -> Result<Self, String> {
        let address = |text: &str| {
            let parsed = if config.allow_http {
                PeerAddress::allowing_http(text)
            } else {
                PeerAddress::new(text)
            };
            parsed.map_err(|e| match e {
                AddressError::NotHttps if !config.allow_http => format!(
                    "{e}; set `allow_http` only if the network between the servers encrypts by \
                     itself"
                ),
                e => e.to_string(),
            })
        };
        let name = config.name.trim();
        if name.chars().count() > MAX_NAME {
            return Err(format!("`name` is longer than {MAX_NAME} characters"));
        }
        for (member, value) in [
            ("address", &config.address),
            ("fingerprint", &config.fingerprint),
        ] {
            if value.trim().is_empty() {
                return Err(format!("`{member}` is missing"));
            }
        }
        let public = address(&config.address).map_err(|e| format!("`address`: {e}"))?;
        let server_address = match &config.server_address {
            Some(text) => address(text).map_err(|e| format!("`server_address`: {e}"))?,
            None => public.clone(),
        };
        let fingerprint = config
            .fingerprint
            .trim()
            .parse()
            .map_err(|e| format!("`fingerprint`: {e}"))?;
        let client = Client::new(own.clone(), server_address.clone(), fingerprint)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            name: name.to_owned(),
            address: public,
            server_address,
            fingerprint,
            http: http.clone(),
            client,
            key: OnceLock::new(),
            last_check: Mutex::default(),
        })
    }

    /// The administrator's name for it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The address its users open.
    pub fn address(&self) -> &PeerAddress {
        &self.address
    }

    /// The address this server calls.
    pub fn server_address(&self) -> &PeerAddress {
        &self.server_address
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// Calls its operations, signed with this server's key.
    pub fn client(&self) -> &Client<BeamServer> {
        &self.client
    }

    /// What this one and `other` both claim, if anything.
    fn clash(&self, other: &Self) -> Option<&'static str> {
        if self.name.to_lowercase() == other.name.to_lowercase() {
            Some("name")
        } else if self.fingerprint == other.fingerprint {
            Some("fingerprint")
        } else if self.address == other.address {
            Some("address")
        } else if self.server_address == other.server_address {
            Some("server_address")
        } else {
            None
        }
    }
}

impl Peers {
    /// The peers `config` describes. Nothing is contacted.
    ///
    /// # Errors
    ///
    /// When the key or an entry cannot be used; the message names it.
    pub fn new(config: &LinkConfig) -> Result<Self, String> {
        let key = config
            .key
            .as_deref()
            .map(SecretKey::from_encoded)
            .transpose()
            .map_err(|e| format!("WW_LINK_KEY: {e}"))?
            .map(Arc::new);
        if config.beam_servers.is_empty() {
            return Ok(Self {
                key,
                servers: Vec::new(),
            });
        }
        let Some(own) = &key else {
            return Err(
                "Beam servers are configured without WW_LINK_KEY: make a key with `stacks-api \
                 generate-link-key`"
                    .to_owned(),
            );
        };
        let http = reqwest::Client::builder()
            // The key is fetched from the configured address and no other.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| format!("the HTTP client for Beam servers: {e}"))?;
        let mut servers: Vec<BeamPeer> = Vec::new();
        for (index, entry) in config.beam_servers.iter().enumerate() {
            if entry.name.trim().is_empty() {
                return Err(format!("Beam server {}: `name` is missing", index + 1));
            }
            let named = |e: String| format!("Beam server {:?}: {e}", entry.name.trim());
            let server = BeamPeer::new(entry, own, &http).map_err(named)?;
            if server.fingerprint == own.fingerprint() {
                return Err(named(
                    "`fingerprint` is this server's own, not the Beam server's".to_owned(),
                ));
            }
            for other in &servers {
                if let Some(member) = server.clash(other) {
                    return Err(named(format!(
                        "`{member}` is the same as that of {:?}",
                        other.name
                    )));
                }
            }
            servers.push(server);
        }
        Ok(Self { key, servers })
    }

    /// This server's own public key, when it has one.
    pub fn public_key(&self) -> Option<&PublicKey> {
        self.key.as_deref().map(SecretKey::public_key)
    }

    /// The configured Beam servers, in the administrator's order.
    pub fn beam_servers(&self) -> &[BeamPeer] {
        &self.servers
    }

    /// The Beam server the administrator gave this name.
    pub fn named(&self, name: &str) -> Option<&BeamPeer> {
        self.servers.iter().find(|s| s.name == name)
    }

    /// The Beam server whose key has this fingerprint.
    pub fn find(&self, fingerprint: &Fingerprint) -> Option<&BeamPeer> {
        self.servers.iter().find(|s| s.fingerprint == *fingerprint)
    }

    /// Check everything about a request but its body: that it is meant for
    /// this server, made just now, and signed by a configured peer.
    ///
    /// A peer's key that is not known yet is fetched first.
    pub async fn verify_head(
        &self,
        db: &DatabaseConnection,
        head: RequestHead<'_>,
        headers: &HeaderMap,
    ) -> Result<PendingRequest, Refusal> {
        self.head(db, head, headers).await.map_err(Refusal::noted)
    }

    async fn head(
        &self,
        db: &DatabaseConnection,
        head: RequestHead<'_>,
        headers: &HeaderMap,
    ) -> Result<PendingRequest, Refusal> {
        let own = self.public_key().ok_or(Refusal::NotConfigured)?;
        let verifier = Verifier::new(own.fingerprint());
        let mut signer = None;
        let verified = verifier.verify_head(head, headers, Timestamp::now(), |fingerprint| {
            signer = self.find(fingerprint);
            signer.and_then(|peer| peer.key.get())
        });
        match (verified, signer) {
            (Err(VerifyError::UnknownPeer), Some(peer)) => {
                if !peer.has_key(db).await {
                    return Err(Refusal::KeyUnavailable);
                }
                Ok(verifier.verify_head(head, headers, Timestamp::now(), |_| peer.key.get())?)
            }
            (verified, _) => Ok(verified?),
        }
    }

    /// Check the body of a request whose head passed, and spend its nonce.
    /// Only then is it the named peer's, and may be acted on.
    pub async fn accept(
        &self,
        db: &DatabaseConnection,
        pending: PendingRequest,
        body: &[u8],
    ) -> Result<&BeamPeer, Refusal> {
        let verified = pending
            .verify_body(body, Timestamp::now(), &NonceTable(db))
            .await
            .map_err(|e| Refusal::from(e).noted())?;
        let peer = self
            .find(&verified.peer)
            .ok_or_else(|| Refusal::from(VerifyError::UnknownPeer).noted())?;
        metrics::counter!("stacks_peer_requests_accepted_total", "peer" => peer.name.clone())
            .increment(1);
        peer.heard_from(db).await;
        Ok(peer)
    }

    /// Check every peer now, all at once.
    pub async fn check_all(&self, db: &DatabaseConnection) {
        futures::future::join_all(self.servers.iter().map(|peer| async {
            let mut last = peer.last_check.lock().await;
            peer.check(db, &mut last).await;
        }))
        .await;
    }

    /// Check every peer, and forget the nonces that have expired, now and
    /// every `interval` until `stop`.
    pub async fn watch(
        &self,
        db: &DatabaseConnection,
        interval: Duration,
        stop: CancellationToken,
    ) {
        let watching = async {
            loop {
                self.check_all(db).await;
                if let Err(e) = nonces::forget_expired(db, Utc::now()).await {
                    tracing::warn!(error = %e, "could not delete expired peer nonces");
                }
                if self.servers.is_empty() {
                    return;
                }
                tokio::time::sleep(interval).await;
            }
        };
        tokio::select! {
            () = stop.cancelled() => {}
            () = watching => {}
        }
    }
}

#[cfg(test)]
mod tests;
