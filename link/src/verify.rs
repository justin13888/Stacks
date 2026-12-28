//! Verifying a signed request before anything acts on it.
//!
//! [`Verifier::verify_head`] checks everything but the body, so a stranger's
//! request is refused before its body is read. What it returns names the peer
//! only through [`PendingRequest::verify_body`], which checks the body against
//! its signed digest and spends the nonce.

use std::borrow::Borrow;
use std::error::Error;
use std::future::Future;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderName};
use jiff::Timestamp;
use sfv::{BareItem, Dictionary, List, ListEntry, Parser};

use crate::key::{Algorithm, Fingerprint, PublicKey, sha256};
use crate::signature::{
    ALGORITHMS, CONTENT_DIGEST, MAX_LIFETIME_SECS, PROTOCOL_TAG, Params, RECEIVER, RequestHead,
    SIGNATURE, SIGNATURE_INPUT, is_nonce, signature_base,
};

#[cfg(test)]
mod tests;

/// How far the two servers' clocks may differ, in seconds.
pub const CLOCK_SKEW_SECS: i64 = 30;

/// The longest header value that is parsed. The largest legitimate one, the
/// two signatures, is about 4.5 KB.
const MAX_HEADER_LEN: usize = 16 * 1024;

/// Why a request was refused. Safe to log and to send: it carries no key,
/// signature, header or body.
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("the `{0}` header is missing")]
    MissingHeader(HeaderName),
    #[error("the `{0}` header is not one this protocol sends")]
    MalformedHeader(HeaderName),
    #[error("the request is signed for another server")]
    WrongReceiver,
    #[error("the request has no {0} signature")]
    MissingSignature(Algorithm),
    #[error("the two signatures do not have the same parameters")]
    MismatchedSignatures,
    #[error("the request is not signed for protocol `{PROTOCOL_TAG}`")]
    UnsupportedProtocol,
    #[error("the request is valid for longer than {MAX_LIFETIME_SECS} seconds, or for no time")]
    InvalidLifetime,
    #[error("the request was made in the future: the servers' clocks differ")]
    NotYetValid,
    #[error("the request has expired, or the servers' clocks differ")]
    Expired,
    #[error("the request is signed by a server that is not configured as a peer")]
    UnknownPeer,
    #[error("the {0} signature does not match the request")]
    InvalidSignature(Algorithm),
    #[error("the body does not match its digest")]
    BodyMismatch,
    #[error("the request was already received")]
    Replayed,
    #[error("the nonce could not be recorded")]
    NonceStore(#[source] Box<dyn Error + Send + Sync>),
}

/// Where a server remembers the nonces it has seen.
///
/// It has to outlive a restart, or a request could be replayed across one.
pub trait NonceStore {
    type Error: Error + Send + Sync + 'static;

    /// Record `nonce` for `peer`, atomically, and say whether it was new.
    /// The record may be dropped once `keep_until` has passed, never sooner.
    fn insert(
        &self,
        peer: &Fingerprint,
        nonce: &str,
        keep_until: Timestamp,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
}

/// Verifies the requests sent to one server.
#[derive(Debug, Clone, Copy)]
pub struct Verifier {
    receiver: Fingerprint,
}

impl Verifier {
    /// For the server whose own key has this fingerprint.
    pub fn new(receiver: Fingerprint) -> Self {
        Self { receiver }
    }

    /// Check a request's receiver, time window, sender and both signatures.
    ///
    /// `peer` answers with the key of a configured peer, and `None` for any
    /// other fingerprint.
    pub fn verify_head<K: Borrow<PublicKey>>(
        &self,
        head: RequestHead<'_>,
        headers: &HeaderMap,
        now: Timestamp,
        peer: impl FnOnce(&Fingerprint) -> Option<K>,
    ) -> Result<PendingRequest, VerifyError> {
        let receiver = single_header(headers, RECEIVER)?;
        if receiver.parse() != Ok(self.receiver) {
            return Err(VerifyError::WrongReceiver);
        }
        let content_digest = single_header(headers, CONTENT_DIGEST)?;
        let body_digest =
            parse_digest(content_digest).ok_or(VerifyError::MalformedHeader(CONTENT_DIGEST))?;

        let inputs = dictionary(headers, SIGNATURE_INPUT)?;
        let signatures = dictionary(headers, SIGNATURE)?;
        let params = shared_params(&inputs)?;
        check_window(&params, now)?;

        let key = peer(&params.signer).ok_or(VerifyError::UnknownPeer)?;
        let key: &PublicKey = key.borrow();
        if key.fingerprint() != params.signer {
            return Err(VerifyError::UnknownPeer);
        }

        for algorithm in ALGORITHMS {
            let signature = match signatures.get(algorithm.label()) {
                Some(ListEntry::Item(item)) if item.params.is_empty() => {
                    item.bare_item.as_byte_sequence()
                }
                Some(_) => None,
                None => return Err(VerifyError::MissingSignature(algorithm)),
            }
            .ok_or(VerifyError::MalformedHeader(SIGNATURE))?;
            let base = signature_base(
                head,
                content_digest,
                &self.receiver,
                &params.serialize(algorithm),
            );
            if !key.verifies(algorithm, base.as_bytes(), signature) {
                return Err(VerifyError::InvalidSignature(algorithm));
            }
        }
        Ok(PendingRequest {
            params,
            body_digest,
        })
    }
}

/// A request whose head is verified and whose body is not yet: not to be acted
/// on before [`verify_body`](Self::verify_body).
#[derive(Debug)]
#[must_use = "the body and the nonce are not verified yet"]
pub struct PendingRequest {
    params: Params,
    body_digest: [u8; 32],
}

impl PendingRequest {
    /// Check the body and spend the nonce. `now` is read after the body
    /// arrived: a request that expired on the way is refused, since its nonce
    /// may already be forgotten.
    pub async fn verify_body<N: NonceStore>(
        self,
        body: &[u8],
        now: Timestamp,
        nonces: &N,
    ) -> Result<VerifiedRequest, VerifyError> {
        if sha256(body) != self.body_digest {
            return Err(VerifyError::BodyMismatch);
        }
        check_window(&self.params, now)?;
        // One second past the last moment `check_window` accepts.
        let keep_until = Timestamp::from_second(self.params.expires + CLOCK_SKEW_SECS + 1)
            .map_err(|_| VerifyError::InvalidLifetime)?;
        let peer = self.params.signer;
        let fresh = nonces
            .insert(&peer, &self.params.nonce, keep_until)
            .await
            .map_err(|error| VerifyError::NonceStore(Box::new(error)))?;
        if !fresh {
            return Err(VerifyError::Replayed);
        }
        Ok(VerifiedRequest { peer })
    }
}

/// Proof that a request came from `peer`, whole and for the first time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedRequest {
    pub peer: Fingerprint,
}

/// The value of a header sent exactly once.
fn single_header(headers: &HeaderMap, name: HeaderName) -> Result<&str, VerifyError> {
    let mut values = headers.get_all(&name).iter();
    let value = match (values.next(), values.next()) {
        (Some(value), None) => value,
        (None, _) => return Err(VerifyError::MissingHeader(name)),
        (Some(_), Some(_)) => return Err(VerifyError::MalformedHeader(name)),
    };
    match value.to_str() {
        Ok(text) if text.len() <= MAX_HEADER_LEN => Ok(text),
        _ => Err(VerifyError::MalformedHeader(name)),
    }
}

fn dictionary(headers: &HeaderMap, name: HeaderName) -> Result<Dictionary, VerifyError> {
    Parser::new(single_header(headers, name.clone())?)
        .parse()
        .map_err(|_| VerifyError::MalformedHeader(name))
}

/// The digest in a `Content-Digest`, in the one form this protocol sends.
fn parse_digest(value: &str) -> Option<[u8; 32]> {
    let encoded = value.strip_prefix("sha-256=:")?.strip_suffix(':')?;
    STANDARD.decode(encoded).ok()?.try_into().ok()
}

/// The parameters of both signatures, which have to be the same but for `alg`.
/// Signatures under other labels are not this protocol's, and are ignored.
fn shared_params(inputs: &Dictionary) -> Result<Params, VerifyError> {
    let [ed25519, ml_dsa_65] = ALGORITHMS.map(|algorithm| {
        let entry = inputs
            .get(algorithm.label())
            .ok_or(VerifyError::MissingSignature(algorithm))?;
        parse_params(algorithm, entry)
    });
    let (ed25519, ml_dsa_65) = (ed25519?, ml_dsa_65?);
    if ed25519 != ml_dsa_65 {
        return Err(VerifyError::MismatchedSignatures);
    }
    Ok(ed25519)
}

fn parse_params(algorithm: Algorithm, entry: &ListEntry) -> Result<Params, VerifyError> {
    const MALFORMED: VerifyError = VerifyError::MalformedHeader(SIGNATURE_INPUT);
    let ListEntry::InnerList(list) = entry else {
        return Err(MALFORMED);
    };
    let text = |name: &str| {
        list.params
            .get(name)
            .and_then(BareItem::as_string)
            .map(|value| value.as_str())
    };
    let seconds = |name: &str| {
        list.params
            .get(name)
            .and_then(BareItem::as_integer)
            .map(i64::from)
    };
    if text("tag") != Some(PROTOCOL_TAG) {
        return Err(VerifyError::UnsupportedProtocol);
    }
    let params = Params {
        created: seconds("created").ok_or(MALFORMED)?,
        expires: seconds("expires").ok_or(MALFORMED)?,
        nonce: text("nonce")
            .filter(|nonce| is_nonce(nonce))
            .ok_or(MALFORMED)?
            .to_owned(),
        signer: text("keyid")
            .and_then(|keyid| keyid.parse().ok())
            .ok_or(MALFORMED)?,
    };
    // Covering another set of components, in another order, or with another
    // parameter, is another protocol: the whole member has to be the one the
    // values above serialize to.
    let expected: List = Parser::new(&params.serialize(algorithm))
        .parse()
        .map_err(|_| MALFORMED)?;
    if expected.as_slice() != std::slice::from_ref(entry) {
        return Err(MALFORMED);
    }
    Ok(params)
}

/// Structured-field integers have at most 15 digits, so none of this overflows.
fn check_window(params: &Params, now: Timestamp) -> Result<(), VerifyError> {
    let now = now.as_second();
    if !(1..=MAX_LIFETIME_SECS).contains(&(params.expires - params.created)) {
        return Err(VerifyError::InvalidLifetime);
    }
    if params.created > now + CLOCK_SKEW_SECS {
        return Err(VerifyError::NotYetValid);
    }
    if params.expires < now - CLOCK_SKEW_SECS {
        return Err(VerifyError::Expired);
    }
    Ok(())
}
