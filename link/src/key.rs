//! A server's hybrid key: Ed25519 and ML-DSA-65 (FIPS 204), used together.
//!
//! A signature by one half alone is never enough, so a request stays
//! unforgeable while either algorithm holds.

use std::fmt;
use std::str::FromStr;

use aws_lc_rs::digest::{SHA256, SHA256_OUTPUT_LEN, digest};
use aws_lc_rs::rand;
use aws_lc_rs::signature::{
    ED25519, ED25519_PUBLIC_KEY_LEN, Ed25519KeyPair, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING,
    ParsedPublicKey, PqdsaKeyPair,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use zeroize::Zeroizing;

/// What an encoded secret starts with, naming what it is and its version.
const SECRET_PREFIX: &str = "stacks-link-sk1_";
/// The version of the public key's encoding, hashed in front of the keys.
const PUBLIC_KEY_CONTEXT: &[u8] = b"stacks-link public key v1\0";
const SEED_LEN: usize = 32;
const CHECKSUM_LEN: usize = 4;
const SECRET_LEN: usize = 2 * SEED_LEN + CHECKSUM_LEN;
/// FIPS 204, table 2.
const ML_DSA_65_PUBLIC_KEY_LEN: usize = 1952;

/// The two algorithms every request is signed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Ed25519,
    MlDsa65,
}

impl fmt::Display for Algorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ed25519 => "Ed25519",
            Self::MlDsa65 => "ML-DSA-65",
        })
    }
}

/// Why a key, or a fingerprint, was not accepted. Never quotes the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("the link secret does not start with `{SECRET_PREFIX}`")]
    NotASecret,
    #[error("the link secret is damaged: it was mistyped or cut short")]
    DamagedSecret,
    #[error("the fingerprint is not `sha256:` followed by 64 lower-case hex digits")]
    InvalidFingerprint,
    #[error("the key document has version {0}; this build reads version 1")]
    UnsupportedVersion(u32),
    #[error("the {0} public key is not valid")]
    InvalidPublicKey(Algorithm),
    #[error("the key has fingerprint {actual}, not the expected {expected}")]
    FingerprintMismatch {
        expected: Fingerprint,
        actual: Fingerprint,
    },
    #[error("the cryptographic library failed")]
    Crypto,
}

/// The SHA-256 of a server's public keys: how an administrator names a peer.
///
/// Written `sha256:` and 64 lower-case hex digits, and read back only so.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint([u8; SHA256_OUTPUT_LEN]);

impl Fingerprint {
    pub fn as_bytes(&self) -> &[u8; SHA256_OUTPUT_LEN] {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha256:{}", hex::encode(self.0))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Fingerprint {
    type Err = KeyError;

    fn from_str(text: &str) -> Result<Self, KeyError> {
        let digits = text
            .strip_prefix("sha256:")
            .filter(|digits| !digits.bytes().any(|b| b.is_ascii_uppercase()))
            .ok_or(KeyError::InvalidFingerprint)?;
        let mut bytes = [0; SHA256_OUTPUT_LEN];
        hex::decode_to_slice(digits, &mut bytes).map_err(|_| KeyError::InvalidFingerprint)?;
        Ok(Self(bytes))
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

/// A secret key as an administrator stores it: `stacks-link-sk1_` and
/// base64url of both seeds and a checksum. `Debug` hides it, and it is zeroed
/// when dropped.
pub struct EncodedSecret(Zeroizing<String>);

impl EncodedSecret {
    /// The secret itself, to print once or write to a configuration file.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for EncodedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EncodedSecret(..)")
    }
}

/// A server's own key, able to sign.
///
/// AWS-LC holds both private halves and clears them when the key is dropped.
pub struct SecretKey {
    ed25519: Ed25519KeyPair,
    ml_dsa_65: PqdsaKeyPair,
    public: PublicKey,
}

impl SecretKey {
    /// A new key, with the encoding to store: the only time it is available.
    pub fn generate() -> Result<(Self, EncodedSecret), KeyError> {
        let mut seeds = Zeroizing::new([0; 2 * SEED_LEN]);
        rand::fill(&mut *seeds).map_err(|_| KeyError::Crypto)?;
        Ok((Self::from_seeds(&seeds)?, encode_secret(&seeds)))
    }

    /// Load a key from its encoding. Surrounding whitespace is ignored, since
    /// a secret file usually ends in a newline.
    pub fn from_encoded(encoded: &str) -> Result<Self, KeyError> {
        let body = encoded
            .trim()
            .strip_prefix(SECRET_PREFIX)
            .ok_or(KeyError::NotASecret)?;
        let mut bytes = Zeroizing::new([0; SECRET_LEN]);
        let length = URL_SAFE_NO_PAD
            .decode_slice(body, &mut *bytes)
            .map_err(|_| KeyError::DamagedSecret)?;
        let (seeds, sum) = bytes
            .split_first_chunk::<{ 2 * SEED_LEN }>()
            .ok_or(KeyError::DamagedSecret)?;
        if length != SECRET_LEN || sum != checksum(seeds) {
            return Err(KeyError::DamagedSecret);
        }
        Self::from_seeds(seeds)
    }

    fn from_seeds(seeds: &[u8; 2 * SEED_LEN]) -> Result<Self, KeyError> {
        let (ed25519, ml_dsa_65) = seeds.split_at(SEED_LEN);
        let ed25519 = Ed25519KeyPair::from_seed_unchecked(ed25519).map_err(|_| KeyError::Crypto)?;
        let ml_dsa_65 =
            PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, ml_dsa_65).map_err(|_| KeyError::Crypto)?;
        let public = PublicKey::from_halves(
            ed25519.public_key().as_ref(),
            ml_dsa_65.public_key().as_ref(),
        )?;
        Ok(Self {
            ed25519,
            ml_dsa_65,
            public,
        })
    }

    pub fn public_key(&self) -> &PublicKey {
        &self.public
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.public.fingerprint
    }

    pub(crate) fn sign(&self, algorithm: Algorithm, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        match algorithm {
            Algorithm::Ed25519 => self
                .ed25519
                .try_sign(message)
                .map(|signature| signature.as_ref().to_vec())
                .map_err(|_| KeyError::Crypto),
            Algorithm::MlDsa65 => {
                let mut signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
                self.ml_dsa_65
                    .sign(message, &mut signature)
                    .map_err(|_| KeyError::Crypto)?;
                Ok(signature)
            }
        }
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey({}, ..)", self.fingerprint())
    }
}

fn encode_secret(seeds: &[u8; 2 * SEED_LEN]) -> EncodedSecret {
    let mut bytes = Zeroizing::new([0; SECRET_LEN]);
    let (head, tail) = bytes.split_at_mut(2 * SEED_LEN);
    head.copy_from_slice(seeds);
    tail.copy_from_slice(&checksum(seeds));
    let body = Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes.as_slice()));
    // Sized up front: growing would leave a copy of the secret behind.
    let mut text = Zeroizing::new(String::with_capacity(SECRET_PREFIX.len() + body.len()));
    text.push_str(SECRET_PREFIX);
    text.push_str(&body);
    EncodedSecret(text)
}

/// Tells a mistyped secret from another valid one.
fn checksum(seeds: &[u8; 2 * SEED_LEN]) -> [u8; CHECKSUM_LEN] {
    let mut input = Zeroizing::new(Vec::with_capacity(SECRET_PREFIX.len() + seeds.len()));
    input.extend_from_slice(SECRET_PREFIX.as_bytes());
    input.extend_from_slice(seeds);
    let mut sum = [0; CHECKSUM_LEN];
    sum.copy_from_slice(&sha256(&input)[..CHECKSUM_LEN]);
    sum
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; SHA256_OUTPUT_LEN] {
    let mut out = [0; SHA256_OUTPUT_LEN];
    out.copy_from_slice(digest(&SHA256, bytes).as_ref());
    out
}

/// The public half of a server's key.
#[derive(Clone)]
pub struct PublicKey {
    ed25519: ParsedPublicKey,
    ml_dsa_65: ParsedPublicKey,
    fingerprint: Fingerprint,
}

impl PublicKey {
    /// From the raw public keys: 32 bytes of Ed25519, 1952 of ML-DSA-65.
    pub fn from_halves(ed25519: &[u8], ml_dsa_65: &[u8]) -> Result<Self, KeyError> {
        // The lengths are checked here because the library would also read an
        // X.509 encoding, which has another fingerprint.
        let parse = |algorithm, bytes: &[u8]| {
            let parsed = match algorithm {
                Algorithm::Ed25519 if bytes.len() == ED25519_PUBLIC_KEY_LEN => {
                    ParsedPublicKey::new(&ED25519, bytes)
                }
                Algorithm::MlDsa65 if bytes.len() == ML_DSA_65_PUBLIC_KEY_LEN => {
                    ParsedPublicKey::new(&ML_DSA_65, bytes)
                }
                _ => return Err(KeyError::InvalidPublicKey(algorithm)),
            };
            parsed.map_err(|_| KeyError::InvalidPublicKey(algorithm))
        };
        let fingerprint = Fingerprint(sha256(&encode_public(ed25519, ml_dsa_65)));
        Ok(Self {
            ed25519: parse(Algorithm::Ed25519, ed25519)?,
            ml_dsa_65: parse(Algorithm::MlDsa65, ml_dsa_65)?,
            fingerprint,
        })
    }

    /// The versioned encoding the fingerprint is the SHA-256 of.
    pub fn encode(&self) -> Vec<u8> {
        encode_public(self.ed25519.as_ref(), self.ml_dsa_65.as_ref())
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// The document a server publishes this key in.
    pub fn document(&self) -> PublicKeyDocument {
        PublicKeyDocument {
            version: PublicKeyDocument::VERSION,
            ed25519: URL_SAFE_NO_PAD.encode(&self.ed25519),
            ml_dsa_65: URL_SAFE_NO_PAD.encode(&self.ml_dsa_65),
        }
    }

    pub(crate) fn verifies(&self, algorithm: Algorithm, message: &[u8], signature: &[u8]) -> bool {
        let key = match algorithm {
            Algorithm::Ed25519 => &self.ed25519,
            Algorithm::MlDsa65 => &self.ml_dsa_65,
        };
        key.verify_sig(message, signature).is_ok()
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint)
    }
}

/// Both lengths are fixed by the version, so nothing needs a length prefix.
fn encode_public(ed25519: &[u8], ml_dsa_65: &[u8]) -> Vec<u8> {
    [PUBLIC_KEY_CONTEXT, ed25519, ml_dsa_65].concat()
}

/// A server's public key, as it publishes it. Anyone may read it, and it
/// proves nothing until it matches a fingerprint an administrator configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(kynos::Schema))]
pub struct PublicKeyDocument {
    /// The version of this document and of the key's encoding: 1.
    pub version: u32,
    /// The Ed25519 public key: 32 bytes, base64url without padding.
    #[cfg_attr(feature = "schema", schema(max_length = 64))]
    pub ed25519: String,
    /// The ML-DSA-65 public key: 1952 bytes, base64url without padding.
    #[cfg_attr(feature = "schema", schema(max_length = 4096))]
    pub ml_dsa_65: String,
}

impl PublicKeyDocument {
    pub const VERSION: u32 = 1;

    /// The key, accepted only when its fingerprint is `expected`.
    pub fn accept(&self, expected: &Fingerprint) -> Result<PublicKey, KeyError> {
        if self.version != Self::VERSION {
            return Err(KeyError::UnsupportedVersion(self.version));
        }
        let decode = |algorithm, text: &str| {
            URL_SAFE_NO_PAD
                .decode(text)
                .map_err(|_| KeyError::InvalidPublicKey(algorithm))
        };
        let key = PublicKey::from_halves(
            &decode(Algorithm::Ed25519, &self.ed25519)?,
            &decode(Algorithm::MlDsa65, &self.ml_dsa_65)?,
        )?;
        if key.fingerprint != *expected {
            return Err(KeyError::FingerprintMismatch {
                expected: *expected,
                actual: key.fingerprint,
            });
        }
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_loads_from_its_encoding() {
        let (key, encoded) = SecretKey::generate().unwrap();
        let loaded = SecretKey::from_encoded(&format!("{}\n", encoded.expose())).unwrap();
        assert_eq!(loaded.fingerprint(), key.fingerprint());
        for algorithm in [Algorithm::Ed25519, Algorithm::MlDsa65] {
            let signature = loaded.sign(algorithm, b"message").unwrap();
            assert!(key.public_key().verifies(algorithm, b"message", &signature));
            assert!(!key.public_key().verifies(algorithm, b"another", &signature));
        }
        let (other, _) = SecretKey::generate().unwrap();
        assert_ne!(other.fingerprint(), key.fingerprint());
    }

    #[test]
    fn a_damaged_secret_is_refused() {
        let (_, encoded) = SecretKey::generate().unwrap();
        let secret = encoded.expose();
        let load = |text: &str| SecretKey::from_encoded(text).map(|_| ()).unwrap_err();
        assert_eq!(load("hunter2"), KeyError::NotASecret);
        assert_eq!(load(SECRET_PREFIX), KeyError::DamagedSecret);
        assert_eq!(load(&secret[..secret.len() - 1]), KeyError::DamagedSecret);
        assert_eq!(load(&format!("{secret}AAAA")), KeyError::DamagedSecret);
        for at in SECRET_PREFIX.len()..secret.len() {
            let swapped = if &secret[at..=at] == "A" { "B" } else { "A" };
            let mistyped = format!("{}{swapped}{}", &secret[..at], &secret[at + 1..]);
            assert_eq!(load(&mistyped), KeyError::DamagedSecret, "character {at}");
        }
    }

    #[test]
    fn debug_shows_no_secret() {
        let (key, encoded) = SecretKey::generate().unwrap();
        assert_eq!(format!("{encoded:?}"), "EncodedSecret(..)");
        assert_eq!(
            format!("{key:?}"),
            format!("SecretKey({}, ..)", key.fingerprint())
        );
        // An error names no part of a secret it refused.
        let body = &encoded.expose()[SECRET_PREFIX.len()..];
        let error = SecretKey::from_encoded(body).unwrap_err();
        assert!(!format!("{error} {error:?}").contains(body));
    }

    #[test]
    fn a_fingerprint_has_one_spelling() {
        let (key, _) = SecretKey::generate().unwrap();
        let text = key.fingerprint().to_string();
        assert_eq!(text.parse(), Ok(key.fingerprint()));
        for wrong in [
            text.replace("sha256:", "SHA256:"),
            text.replace("sha256:", ""),
            format!("sha256:{}", "A".repeat(64)),
            format!("sha256:{}", "g".repeat(64)),
            text[..text.len() - 1].to_owned(),
            format!("{text}00"),
            format!(" {text}"),
        ] {
            assert_eq!(
                wrong.parse::<Fingerprint>(),
                Err(KeyError::InvalidFingerprint),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_key_document_is_accepted_only_by_its_fingerprint() {
        let (key, _) = SecretKey::generate().unwrap();
        let (other, _) = SecretKey::generate().unwrap();
        let document = key.public_key().document();
        let accepted = document.accept(&key.fingerprint()).unwrap();
        assert_eq!(accepted.encode(), key.public_key().encode());
        assert_eq!(
            document.accept(&other.fingerprint()).unwrap_err(),
            KeyError::FingerprintMismatch {
                expected: other.fingerprint(),
                actual: key.fingerprint(),
            }
        );

        // One half swapped is another key.
        let mixed = PublicKeyDocument {
            ed25519: other.public_key().document().ed25519,
            ..document.clone()
        };
        assert!(matches!(
            mixed.accept(&key.fingerprint()),
            Err(KeyError::FingerprintMismatch { .. })
        ));

        let next = PublicKeyDocument {
            version: 2,
            ..document.clone()
        };
        assert_eq!(
            next.accept(&key.fingerprint()).unwrap_err(),
            KeyError::UnsupportedVersion(2)
        );
        let short = PublicKeyDocument {
            ml_dsa_65: "AAAA".into(),
            ..document.clone()
        };
        assert_eq!(
            short.accept(&key.fingerprint()).unwrap_err(),
            KeyError::InvalidPublicKey(Algorithm::MlDsa65)
        );
        let garbled = PublicKeyDocument {
            ed25519: "not base64!".into(),
            ..document
        };
        assert_eq!(
            garbled.accept(&key.fingerprint()).unwrap_err(),
            KeyError::InvalidPublicKey(Algorithm::Ed25519)
        );
    }
}
