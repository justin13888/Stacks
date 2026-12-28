//! What a signature covers: the RFC 9421 signature base of a peer request,
//! and signing it.
//!
//! Every request carries two signatures over the same components, labelled
//! `ed25519` and `ml-dsa-65`. Their parameters differ only in `alg`.

use aws_lc_rs::rand;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Uri, header::InvalidHeaderValue};
use jiff::Timestamp;

use crate::key::{Algorithm, Fingerprint, KeyError, SecretKey, sha256};

/// RFC 9530.
pub const CONTENT_DIGEST: HeaderName = HeaderName::from_static("content-digest");
/// RFC 9421, section 4.1.
pub const SIGNATURE_INPUT: HeaderName = HeaderName::from_static("signature-input");
/// RFC 9421, section 4.2.
pub const SIGNATURE: HeaderName = HeaderName::from_static("signature");
/// The fingerprint of the server the request is for.
pub const RECEIVER: HeaderName = HeaderName::from_static("stacks-link-receiver");

/// The `tag` of every signature: this protocol, at this version.
pub const PROTOCOL_TAG: &str = "stacks-link-v1";

/// The longest a request may be valid, in seconds, and how long
/// [`SecretKey::sign_request`] makes it.
pub const MAX_LIFETIME_SECS: i64 = 60;

const NONCE_LEN: usize = 16;

pub(crate) const ALGORITHMS: [Algorithm; 2] = [Algorithm::Ed25519, Algorithm::MlDsa65];

impl Algorithm {
    /// The signature's name in the `Signature` and `Signature-Input` headers.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::MlDsa65 => "ml-dsa-65",
        }
    }

    /// The `alg` parameter. RFC 9421's registry has no ML-DSA, so that one is
    /// private to this protocol and says so.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::MlDsa65 => "stacks-link-ml-dsa-65",
        }
    }
}

/// The parts of a request the signatures cover besides its headers.
#[derive(Debug, Clone, Copy)]
pub struct RequestHead<'a> {
    pub method: &'a Method,
    /// Only the path and query are signed: a peer may be reached at an address
    /// it does not know, so the receiver is named by fingerprint instead.
    pub uri: &'a Uri,
}

/// The signature parameters both signatures share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Params {
    pub created: i64,
    pub expires: i64,
    pub nonce: String,
    pub signer: Fingerprint,
}

impl Params {
    /// The value of `@signature-params`, which is also the signature's member
    /// of `Signature-Input`. The one serialization this protocol accepts.
    pub(crate) fn serialize(&self, algorithm: Algorithm) -> String {
        format!(
            "(\"@method\" \"@path\" \"@query\" \"content-digest\" \"stacks-link-receiver\")\
             ;created={};expires={};nonce=\"{}\";alg=\"{}\";keyid=\"{}\";tag=\"{PROTOCOL_TAG}\"",
            self.created,
            self.expires,
            self.nonce,
            algorithm.name(),
            self.signer,
        )
    }
}

/// The bytes a signature is over: RFC 9421, section 2.5.
pub(crate) fn signature_base(
    head: RequestHead<'_>,
    content_digest: &str,
    receiver: &Fingerprint,
    params: &str,
) -> String {
    format!(
        "\"@method\": {}\n\
         \"@path\": {}\n\
         \"@query\": ?{}\n\
         \"content-digest\": {content_digest}\n\
         \"stacks-link-receiver\": {receiver}\n\
         \"@signature-params\": {params}",
        head.method,
        head.uri.path(),
        head.uri.query().unwrap_or_default(),
    )
}

/// The `Content-Digest` of a body. A request without one signs the digest of
/// no bytes, so a body cannot be added to it.
pub(crate) fn content_digest(body: &[u8]) -> String {
    format!("sha-256=:{}:", STANDARD.encode(sha256(body)))
}

pub(crate) fn new_nonce() -> Result<String, KeyError> {
    let mut bytes = [0; NONCE_LEN];
    rand::fill(&mut bytes).map_err(|_| KeyError::Crypto)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Whether `nonce` is what [`new_nonce`] makes.
pub(crate) fn is_nonce(nonce: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(nonce)
        .is_ok_and(|bytes| bytes.len() == NONCE_LEN)
}

/// Why a request could not be signed.
#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error("a signature header could not be built")]
    Header(#[from] InvalidHeaderValue),
}

impl SecretKey {
    /// The headers that sign a request to the server with fingerprint
    /// `receiver`. Sign each attempt anew: a repeated nonce is refused.
    pub fn sign_request(
        &self,
        head: RequestHead<'_>,
        body: &[u8],
        receiver: &Fingerprint,
        now: Timestamp,
    ) -> Result<HeaderMap, SignError> {
        let created = now.as_second();
        let params = Params {
            created,
            expires: created + MAX_LIFETIME_SECS,
            nonce: new_nonce()?,
            signer: self.fingerprint(),
        };
        self.sign_with(head, body, receiver, &params)
    }

    pub(crate) fn sign_with(
        &self,
        head: RequestHead<'_>,
        body: &[u8],
        receiver: &Fingerprint,
        params: &Params,
    ) -> Result<HeaderMap, SignError> {
        let content_digest = content_digest(body);
        let mut inputs = Vec::new();
        let mut signatures = Vec::new();
        for algorithm in ALGORITHMS {
            let label = algorithm.label();
            let params = params.serialize(algorithm);
            let base = signature_base(head, &content_digest, receiver, &params);
            let signature = self.sign(algorithm, base.as_bytes())?;
            inputs.push(format!("{label}={params}"));
            signatures.push(format!("{label}=:{}:", STANDARD.encode(signature)));
        }
        let mut headers = HeaderMap::with_capacity(4);
        headers.insert(CONTENT_DIGEST, HeaderValue::from_str(&content_digest)?);
        headers.insert(RECEIVER, HeaderValue::from_str(&receiver.to_string())?);
        headers.insert(SIGNATURE_INPUT, HeaderValue::from_str(&inputs.join(", "))?);
        headers.insert(SIGNATURE, HeaderValue::from_str(&signatures.join(", "))?);
        Ok(headers)
    }
}

#[cfg(test)]
mod tests;
