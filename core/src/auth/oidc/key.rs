//! Ed25519 keys, and the two kinds of JWT they sign: the client assertion
//! that proves Stacks to the provider (`private_key_jwt`, RFC 7523) and the
//! DPoP proof that binds a token to a key (RFC 9449).
//!
//! Both are signed with `EdDSA`. `openidconnect` verifies JWTs but has no
//! support for either of these, so they are assembled here.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use ed25519_dalek::pkcs8::DecodePrivateKey as _;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::auth::random_bytes;

/// The JWS algorithm every key here signs with.
pub(super) const ALGORITHM: &str = "EdDSA";

/// How long a client assertion is valid, in seconds. Each is made for one
/// request, so it only has to outlive that request and some clock drift.
const ASSERTION_LIFETIME_SECS: i64 = 60;

/// An Ed25519 private key. Its `Debug` output holds the public half only.
#[derive(Debug, Clone)]
pub struct ClientKey(SigningKey);

impl ClientKey {
    /// Read a PKCS #8 PEM private key, as `openssl genpkey -algorithm
    /// ed25519` writes it.
    ///
    /// A literal `\n` counts as a line break, so the key also fits on one
    /// line of an environment file. The error never quotes the input.
    pub fn from_pem(pem: &str) -> Result<Self, String> {
        SigningKey::from_pkcs8_pem(pem.replace("\\n", "\n").trim())
            .map(Self)
            .map_err(|_| "not an Ed25519 private key in PKCS #8 PEM form".to_owned())
    }

    /// A new random key.
    pub(super) fn generate() -> Self {
        Self(SigningKey::from_bytes(&random_bytes::<32>()))
    }

    /// The public half as a JSON Web Key, the form providers register.
    pub fn public_jwk(&self) -> Value {
        json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "x": self.x(),
            "kid": self.thumbprint(),
            "use": "sig",
            "alg": ALGORITHM,
        })
    }

    /// The proof that a request comes from this client. `issuer` is the only
    /// audience, as a string: FAPI 2.0 section 5.3.3.1 accepts nothing else.
    pub(super) fn assertion(&self, client_id: &str, issuer: &str) -> String {
        let now = Utc::now().timestamp();
        self.sign(
            &json!({ "typ": "JWT", "alg": ALGORITHM, "kid": self.thumbprint() }),
            &json!({
                "iss": client_id,
                "sub": client_id,
                "aud": issuer,
                "jti": unique_id(),
                "iat": now,
                "exp": now + ASSERTION_LIFETIME_SECS,
            }),
        )
    }

    /// The DPoP proof for one `method` request to `url`, carrying the nonce
    /// the provider asked for, if it did.
    pub(super) fn proof(&self, method: &str, url: &str, nonce: Option<&str>) -> String {
        let mut claims = json!({
            "jti": unique_id(),
            "htm": method,
            "htu": url,
            "iat": Utc::now().timestamp(),
        });
        if let Some(nonce) = nonce {
            claims["nonce"] = nonce.into();
        }
        self.sign(
            &json!({
                "typ": "dpop+jwt",
                "alg": ALGORITHM,
                "jwk": { "kty": "OKP", "crv": "Ed25519", "x": self.x() },
            }),
            &claims,
        )
    }

    fn x(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0.verifying_key().as_bytes())
    }

    /// The key's RFC 7638 thumbprint, which serves as its id.
    fn thumbprint(&self) -> String {
        // The required members only, in this order and without whitespace.
        let canonical = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{}"}}"#, self.x());
        URL_SAFE_NO_PAD.encode(Sha256::digest(canonical))
    }

    fn sign(&self, header: &Value, claims: &Value) -> String {
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let message = format!("{}.{}", part(header), part(claims));
        let signature = self.0.sign(message.as_bytes()).to_bytes();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

/// A `jti` no other JWT has: 128 random bits.
fn unique_id() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<16>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    /// The example key of RFC 8037 appendix A, as PKCS #8 PEM.
    fn rfc_8037_pem() -> String {
        let seed = URL_SAFE_NO_PAD
            .decode("nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A")
            .unwrap();
        let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
        der.extend(seed);
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(der)
        )
    }

    fn part(jwt: &str, index: usize) -> Value {
        let part = jwt.split('.').nth(index).unwrap();
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    }

    #[test]
    fn the_public_jwk_matches_rfc_8037() {
        let jwk = ClientKey::from_pem(&rfc_8037_pem()).unwrap().public_jwk();
        assert_eq!(
            jwk,
            json!({
                "kty": "OKP",
                "crv": "Ed25519",
                "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo",
                "kid": "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k",
                "use": "sig",
                "alg": "EdDSA",
            })
        );
    }

    #[test]
    fn a_pem_key_may_be_written_on_one_line() {
        let one_line = rfc_8037_pem().replace('\n', "\\n");
        assert!(!one_line.contains('\n'));
        assert_eq!(
            ClientKey::from_pem(&one_line).unwrap().public_jwk(),
            ClientKey::from_pem(&rfc_8037_pem()).unwrap().public_jwk()
        );
    }

    #[test]
    fn an_unusable_key_is_refused_without_being_quoted() {
        let err = ClientKey::from_pem("hunter2").unwrap_err();
        assert!(err.contains("Ed25519"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
    }

    #[test]
    fn an_assertion_names_only_the_issuer_and_lasts_a_minute() {
        let key = ClientKey::generate();
        let first = key.assertion("stacks", "https://idp.example");
        let claims = part(&first, 1);
        assert_eq!(claims["iss"], "stacks");
        assert_eq!(claims["sub"], "stacks");
        assert_eq!(claims["aud"], "https://idp.example");
        let lifetime = claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap();
        assert_eq!(lifetime, 60);
        let second = key.assertion("stacks", "https://idp.example");
        assert_ne!(claims["jti"], part(&second, 1)["jti"]);
    }

    #[test]
    fn a_proof_carries_the_public_key_only() {
        let key = ClientKey::generate();
        let proof = key.proof("POST", "https://idp.example/token", None);
        let header = part(&proof, 0);
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["jwk"].as_object().unwrap().len(), 3);
        assert_eq!(header["jwk"]["x"], key.public_jwk()["x"]);
        assert_eq!(part(&proof, 1).get("nonce"), None);
        let proof = key.proof("POST", "https://idp.example/token", Some("n1"));
        assert_eq!(part(&proof, 1)["nonce"], "n1");
    }
}
