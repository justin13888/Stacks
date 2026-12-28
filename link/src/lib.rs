//! The protocol a Stacks server and a Beam server speak to each other.
//!
//! `docs/peer-protocol.md` specifies it; both servers use this crate, so
//! neither implements the security-critical part again:
//!
//! - [`key`]: the hybrid Ed25519 and ML-DSA-65 key, its fingerprint, and the
//!   document it is published in.
//! - [`signature`] and [`verify`]: signed requests (RFC 9421, RFC 9530) and
//!   their verification.
//! - [`token`]: the single-use secrets of the pairing flow.
//! - [`wire`]: the body of every operation.
//! - [`client`]: the signed client that calls a peer.

pub mod client;
pub mod key;
pub mod signature;
pub mod token;
pub mod verify;
pub mod wire;

pub use client::{BeamServer, Client, ClientError, PeerAddress, StacksServer};
pub use key::{EncodedSecret, Fingerprint, KeyError, PublicKey, PublicKeyDocument, SecretKey};
pub use signature::RequestHead;
pub use token::Token;
pub use verify::{NonceStore, PendingRequest, VerifiedRequest, Verifier, VerifyError};
