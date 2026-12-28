//! The signed client that calls a peer.
//!
//! [`Client<BeamServer>`] has the operations Beam receives and
//! [`Client<StacksServer>`] those Stacks receives, so neither server can call
//! an operation its peer does not have.

use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;

use http::header::{ACCEPT, CONTENT_TYPE};
use http::{Method, StatusCode, Uri};
use jiff::Timestamp;
use reqwest::redirect;
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::{Host, Url};

use crate::key::{Fingerprint, KeyError, PublicKey, PublicKeyDocument, SecretKey};
use crate::signature::{RequestHead, SignError};
use crate::wire::{
    AvailabilityQuery, AvailableTitles, ConfirmPairing, EndLink, LinkEventBatch, LinkListPage,
    LinkListQuery, LookUpPairing, PairingRequest, RedeemPairing, RedeemedPairing, WatchStateQuery,
    WatchStates, paths, problems,
};

/// How long a connection may take to open.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a whole call may take, its answer included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The largest answer that is read.
pub const MAX_RESPONSE_LEN: usize = 4 * 1024 * 1024;

mod sealed {
    pub trait Sealed {}
}

/// Which of the two servers a client calls.
pub trait PeerServer: sealed::Sealed {
    /// What the paths of its peer operations start with.
    const PREFIX: &'static str;
}

/// The peer is a Beam server.
#[derive(Debug)]
pub enum BeamServer {}
/// The peer is a Stacks server.
#[derive(Debug)]
pub enum StacksServer {}

impl sealed::Sealed for BeamServer {}
impl sealed::Sealed for StacksServer {}

impl PeerServer for BeamServer {
    const PREFIX: &'static str = paths::BEAM_PREFIX;
}
impl PeerServer for StacksServer {
    const PREFIX: &'static str = paths::STACKS_PREFIX;
}

/// The address of a server: scheme, host and port, and nothing after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerAddress(Url);

/// Why an address was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("the address is not a URL: {0}")]
    NotAUrl(#[from] url::ParseError),
    #[error("the address does not start with https://")]
    NotHttps,
    #[error("the address has more than a scheme, a host and a port")]
    NotAnOrigin,
}

impl PeerAddress {
    /// An `https://` address.
    pub fn new(address: &str) -> Result<Self, AddressError> {
        Self::parse(address, false)
    }

    /// An `https://` or `http://` address. Over plain `http` the signatures
    /// still stop forged requests, but anyone on the way reads both servers'
    /// traffic and can forge the answers: only for a network that encrypts by
    /// itself, and only where the administrator said so.
    pub fn allowing_http(address: &str) -> Result<Self, AddressError> {
        Self::parse(address, true)
    }

    fn parse(address: &str, allow_http: bool) -> Result<Self, AddressError> {
        let url = Url::parse(address)?;
        match url.scheme() {
            "https" => {}
            "http" if allow_http => {}
            _ => return Err(AddressError::NotHttps),
        }
        let named = match url.host() {
            Some(Host::Domain(domain)) => !domain.is_empty(),
            Some(Host::Ipv4(_) | Host::Ipv6(_)) => true,
            None => false,
        };
        let origin = named
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        if origin {
            Ok(Self(url))
        } else {
            Err(AddressError::NotAnOrigin)
        }
    }

    pub fn as_url(&self) -> &Url {
        &self.0
    }

    /// Whether `link`, which a peer sent, leads to this server.
    pub fn contains(&self, link: &str) -> bool {
        Url::parse(link).is_ok_and(|link| {
            link.origin() == self.0.origin()
                && link.username().is_empty()
                && link.password().is_none()
        })
    }
}

/// Why a call to a peer failed. Safe to log: it carries no secret, no URL and
/// nothing from the body of the answer.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the peer did not answer in time")]
    Timeout,
    #[error("the peer could not be reached")]
    Unreachable(#[source] reqwest::Error),
    /// The caller ends its own side of the link.
    #[error("the peer says the link was ended")]
    LinkEnded,
    /// The caller keeps what it had to send, and tries again later.
    #[error("the peer says the link is suspended")]
    LinkSuspended,
    /// The caller keeps what it had to send, and tries again soon: the peer
    /// has yet to learn that the pairing was confirmed.
    #[error("the peer says the link is not confirmed yet")]
    LinkPending,
    #[error("the pairing code or confirmation is unknown, expired or used")]
    PairingRefused,
    #[error("the peer did not accept this server's signature")]
    SignatureRefused,
    #[error("the peer answered with status {0}")]
    Status(StatusCode),
    #[error("the peer's answer is larger than {MAX_RESPONSE_LEN} bytes")]
    ResponseTooLarge,
    #[error("the peer's answer is not what this operation returns")]
    InvalidResponse,
    #[error("the peer's key was not accepted")]
    Key(#[source] KeyError),
    #[error("the request could not be built")]
    Request(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<reqwest::Error> for ClientError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Unreachable(error.without_url())
        }
    }
}

impl From<SignError> for ClientError {
    fn from(error: SignError) -> Self {
        Self::Request(Box::new(error))
    }
}

/// Calls one peer, signing every request for it.
#[derive(Debug)]
pub struct Client<P> {
    http: reqwest::Client,
    key: Arc<SecretKey>,
    address: PeerAddress,
    peer: Fingerprint,
    server: PhantomData<fn() -> P>,
}

impl<P> Clone for Client<P> {
    fn clone(&self) -> Self {
        Self {
            http: self.http.clone(),
            key: Arc::clone(&self.key),
            address: self.address.clone(),
            peer: self.peer,
            server: PhantomData,
        }
    }
}

impl<P: PeerServer> Client<P> {
    /// `key` is this server's own; `address` and `peer` are what the
    /// administrator configured for the other.
    pub fn new(
        key: Arc<SecretKey>,
        address: PeerAddress,
        peer: Fingerprint,
    ) -> Result<Self, ClientError> {
        Self::with_timeouts(key, address, peer, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    fn with_timeouts(
        key: Arc<SecretKey>,
        address: PeerAddress,
        peer: Fingerprint,
        connect: Duration,
        request: Duration,
    ) -> Result<Self, ClientError> {
        let http = reqwest::Client::builder()
            // A signed request is for the configured address and no other.
            .redirect(redirect::Policy::none())
            .https_only(address.as_url().scheme() == "https")
            .connect_timeout(connect)
            .timeout(request)
            .user_agent(concat!("stacks-link/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| ClientError::Request(Box::new(error)))?;
        Ok(Self {
            http,
            key,
            address,
            peer,
            server: PhantomData,
        })
    }

    /// The fingerprint of the peer this client calls.
    pub fn peer(&self) -> Fingerprint {
        self.peer
    }

    /// Fetch the peer's public key, accepting only the one that was
    /// configured.
    pub async fn fetch_key(&self) -> Result<PublicKey, ClientError> {
        let request = self.http.get(self.url(paths::KEY));
        let body = answer(request).await?;
        parse::<PublicKeyDocument>(&body)?
            .accept(&self.peer)
            .map_err(ClientError::Key)
    }

    /// Deliver changes, oldest first. Success means the peer has dealt with
    /// every one of them.
    pub async fn deliver_events(&self, batch: &LinkEventBatch) -> Result<(), ClientError> {
        self.post(paths::EVENTS, batch).await.map(drop)
    }

    /// Tell the peer that a link was ended here.
    pub async fn end_link(&self, link: &EndLink) -> Result<(), ClientError> {
        self.post(paths::END_LINK, link).await.map(drop)
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.address.as_url().clone();
        url.set_path(&format!("{}{path}", P::PREFIX));
        url
    }

    async fn post<B: Serialize>(&self, path: &str, body: &B) -> Result<Vec<u8>, ClientError> {
        let body =
            serde_json::to_vec(body).map_err(|error| ClientError::Request(Box::new(error)))?;
        self.send(Method::POST, self.url(path), body).await
    }

    async fn send(&self, method: Method, url: Url, body: Vec<u8>) -> Result<Vec<u8>, ClientError> {
        let uri: Uri = url
            .as_str()
            .parse()
            .map_err(|error: http::uri::InvalidUri| ClientError::Request(Box::new(error)))?;
        let head = RequestHead {
            method: &method,
            uri: &uri,
        };
        let headers = self
            .key
            .sign_request(head, &body, &self.peer, Timestamp::now())?;
        let mut request = self.http.request(method, url).headers(headers);
        if !body.is_empty() {
            request = request.header(CONTENT_TYPE, "application/json").body(body);
        }
        answer(request).await
    }
}

impl Client<BeamServer> {
    /// Ask whose pairing code this is, without spending it.
    pub async fn look_up_pairing(
        &self,
        pairing: &LookUpPairing,
    ) -> Result<PairingRequest, ClientError> {
        parse(&self.post(paths::LOOK_UP_PAIRING, pairing).await?)
    }

    /// Spend a pairing code the user approved.
    pub async fn redeem_pairing(
        &self,
        pairing: &RedeemPairing,
    ) -> Result<RedeemedPairing, ClientError> {
        parse(&self.post(paths::REDEEM_PAIRING, pairing).await?)
    }

    /// Ask which titles the linked user may play.
    pub async fn availability(
        &self,
        query: &AvailabilityQuery,
    ) -> Result<AvailableTitles, ClientError> {
        parse(&self.post(paths::AVAILABILITY, query).await?)
    }
}

impl Client<StacksServer> {
    /// Hand over the confirmation the user's browser brought back.
    pub async fn confirm_pairing(&self, pairing: &ConfirmPairing) -> Result<(), ClientError> {
        self.post(paths::CONFIRM_PAIRING, pairing).await.map(drop)
    }

    /// Ask for the linked user's watch state of titles new to Beam.
    pub async fn watch_states(&self, query: &WatchStateQuery) -> Result<WatchStates, ClientError> {
        parse(&self.post(paths::WATCH_STATES, query).await?)
    }

    /// One page of the linked user's planned titles or favourites.
    pub async fn list(&self, query: &LinkListQuery) -> Result<LinkListPage, ClientError> {
        let mut url = self.url(paths::LIST);
        query.append_to(&mut url);
        parse(&self.send(Method::GET, url, Vec::new()).await?)
    }
}

/// Send a request and read its answer, up to [`MAX_RESPONSE_LEN`].
async fn answer(request: reqwest::RequestBuilder) -> Result<Vec<u8>, ClientError> {
    let mut response = request.header(ACCEPT, "application/json").send().await?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_RESPONSE_LEN {
            return Err(ClientError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    if status.is_success() {
        return Ok(body);
    }
    Err(refusal(status, &body))
}

/// What a peer's problem document means to the caller.
fn refusal(status: StatusCode, body: &[u8]) -> ClientError {
    #[derive(serde::Deserialize)]
    struct Problem {
        r#type: String,
    }
    let problem = serde_json::from_slice::<Problem>(body).ok();
    let slug = problem
        .as_ref()
        .and_then(|problem| problem.r#type.strip_prefix(problems::BASE));
    match slug {
        Some(problems::LINK_ENDED) => ClientError::LinkEnded,
        Some(problems::LINK_SUSPENDED) => ClientError::LinkSuspended,
        Some(problems::LINK_PENDING) => ClientError::LinkPending,
        Some(problems::PAIRING_REFUSED) => ClientError::PairingRefused,
        Some(problems::SIGNATURE_REFUSED) => ClientError::SignatureRefused,
        _ => ClientError::Status(status),
    }
}

/// The reason stays out of the error: serde quotes what the peer sent.
fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, ClientError> {
    serde_json::from_slice(body).map_err(|_| ClientError::InvalidResponse)
}

#[cfg(test)]
mod tests;
