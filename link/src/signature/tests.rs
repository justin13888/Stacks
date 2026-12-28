//! `link/vectors/v1.json` pins the secret's encoding, the public key's, the
//! fingerprint and the signature base. A change that fails here breaks every
//! deployed peer: it needs a new protocol version, not new vectors.

use serde::{Deserialize, Serialize};

use super::*;
use crate::key::PublicKeyDocument;
use crate::verify::Verifier;

const VECTORS: &str = include_str!("../../vectors/v1.json");

#[derive(Serialize, Deserialize)]
struct Vectors {
    secret: String,
    public_key: PublicKeyDocument,
    /// Hex.
    encoded_public_key: String,
    fingerprint: Fingerprint,
    requests: Vec<Vector>,
}

#[derive(Serialize, Deserialize)]
struct Vector {
    method: String,
    uri: String,
    body: String,
    receiver: Fingerprint,
    created: i64,
    expires: i64,
    nonce: String,
    signature_base_ed25519: String,
    signature_base_ml_dsa_65: String,
    content_digest: String,
    signature_input: String,
    /// ML-DSA signing is randomized, so this is one valid value of many.
    signature: String,
}

impl Vector {
    fn params(&self, signer: Fingerprint) -> Params {
        Params {
            created: self.created,
            expires: self.expires,
            nonce: self.nonce.clone(),
            signer,
        }
    }
}

#[test]
fn the_key_vectors_hold() {
    let vectors: Vectors = serde_json::from_str(VECTORS).unwrap();
    let key = SecretKey::from_encoded(&vectors.secret).unwrap();
    assert_eq!(key.fingerprint(), vectors.fingerprint);
    assert_eq!(key.public_key().document(), vectors.public_key);
    let encoded = key.public_key().encode();
    assert_eq!(hex::encode(&encoded), vectors.encoded_public_key);
    assert_eq!(sha256(&encoded), *vectors.fingerprint.as_bytes());
}

#[test]
fn the_request_vectors_hold() {
    let vectors: Vectors = serde_json::from_str(VECTORS).unwrap();
    let key = SecretKey::from_encoded(&vectors.secret).unwrap();
    assert_eq!(vectors.requests.len(), 2);
    for vector in &vectors.requests {
        let method: Method = vector.method.parse().unwrap();
        let uri: Uri = vector.uri.parse().unwrap();
        let head = RequestHead {
            method: &method,
            uri: &uri,
        };
        let params = vector.params(key.fingerprint());
        let body = vector.body.as_bytes();
        let base = |algorithm| {
            signature_base(
                head,
                &content_digest(body),
                &vector.receiver,
                &params.serialize(algorithm),
            )
        };
        assert_eq!(base(Algorithm::Ed25519), vector.signature_base_ed25519);
        assert_eq!(base(Algorithm::MlDsa65), vector.signature_base_ml_dsa_65);

        let signed = key
            .sign_with(head, body, &vector.receiver, &params)
            .unwrap();
        assert_eq!(signed[CONTENT_DIGEST], vector.content_digest);
        assert_eq!(signed[RECEIVER], vector.receiver.to_string());
        assert_eq!(signed[SIGNATURE_INPUT], vector.signature_input);
        // Ed25519 is deterministic, so its signature is pinned too.
        let ed25519 = |value: &str| value.split_once(", ").unwrap().0.to_owned();
        assert_eq!(
            ed25519(signed[SIGNATURE].to_str().unwrap()),
            ed25519(&vector.signature)
        );

        let mut committed = signed;
        committed.insert(SIGNATURE, vector.signature.parse().unwrap());
        let now = Timestamp::from_second(vector.created).unwrap();
        let _pending = Verifier::new(vector.receiver)
            .verify_head(head, &committed, now, |_| Some(key.public_key()))
            .unwrap();
    }
}

/// Writes the vectors of a new protocol version. Never run it for this one:
/// `cargo test -p stacks-link write_vectors -- --ignored`.
#[test]
#[ignore = "rewrites the committed vectors"]
fn write_vectors() {
    let seeds: Vec<u8> = (0..64).collect();
    let checked = sha256(&[b"stacks-link-sk1_", &seeds[..]].concat());
    let secret = [&seeds[..], &checked[..4]].concat();
    let secret = format!("stacks-link-sk1_{}", URL_SAFE_NO_PAD.encode(secret));
    let key = SecretKey::from_encoded(&secret).unwrap();
    let receiver: Fingerprint = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
    let requests = [
        (
            "POST",
            "/api/v1/peer/links/end",
            r#"{"link":"018f3a52-7c1e-7d55-8a35-5a1f5e0c9b11"}"#,
        ),
        (
            "GET",
            "/api/v1/peer/list?link=018f3a52-7c1e-7d55-8a35-5a1f5e0c9b11&list=planned",
            "",
        ),
    ];
    let requests = requests.map(|(method, uri, body)| {
        let mut vector = Vector {
            method: method.into(),
            uri: uri.into(),
            body: body.into(),
            receiver,
            created: 1_800_000_000,
            expires: 1_800_000_060,
            nonce: "AAECAwQFBgcICQoLDA0ODw".into(),
            signature_base_ed25519: String::new(),
            signature_base_ml_dsa_65: String::new(),
            content_digest: content_digest(body.as_bytes()),
            signature_input: String::new(),
            signature: String::new(),
        };
        let (parsed_method, parsed_uri) = (method.parse().unwrap(), uri.parse().unwrap());
        let head = RequestHead {
            method: &parsed_method,
            uri: &parsed_uri,
        };
        let params = vector.params(key.fingerprint());
        let base = |algorithm| {
            signature_base(
                head,
                &vector.content_digest,
                &receiver,
                &params.serialize(algorithm),
            )
        };
        let bases = [base(Algorithm::Ed25519), base(Algorithm::MlDsa65)];
        [
            vector.signature_base_ed25519,
            vector.signature_base_ml_dsa_65,
        ] = bases;
        let headers = key
            .sign_with(head, body.as_bytes(), &receiver, &params)
            .unwrap();
        vector.signature_input = headers[SIGNATURE_INPUT].to_str().unwrap().into();
        vector.signature = headers[SIGNATURE].to_str().unwrap().into();
        vector
    });
    let vectors = Vectors {
        secret,
        public_key: key.public_key().document(),
        encoded_public_key: hex::encode(key.public_key().encode()),
        fingerprint: key.fingerprint(),
        requests: requests.into(),
    };
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vectors/v1.json");
    let json = serde_json::to_string_pretty(&vectors).unwrap();
    std::fs::write(path, json + "\n").unwrap();
}
