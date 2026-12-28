use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{LazyLock, Mutex};

use http::{HeaderValue, Method, Uri};
use proptest::prelude::*;

use super::*;
use crate::key::SecretKey;
use crate::signature::content_digest;

const NOW: i64 = 1_800_000_000;
const PATH: &str = "/api/v1/peer/events?a=1&b=2";
const BODY: &[u8] = br#"{"link":"x"}"#;

/// The server that signs, the one that receives, and a third.
static SENDER: LazyLock<SecretKey> = LazyLock::new(|| SecretKey::generate().unwrap().0);
static RECEIVING: LazyLock<SecretKey> = LazyLock::new(|| SecretKey::generate().unwrap().0);
static OTHER: LazyLock<SecretKey> = LazyLock::new(|| SecretKey::generate().unwrap().0);

#[derive(Default)]
struct Nonces(Mutex<HashMap<(Fingerprint, String), Timestamp>>);

impl NonceStore for Nonces {
    type Error = Infallible;

    async fn insert(
        &self,
        peer: &Fingerprint,
        nonce: &str,
        keep_until: Timestamp,
    ) -> Result<bool, Infallible> {
        let key = (*peer, nonce.to_owned());
        Ok(self.0.lock().unwrap().insert(key, keep_until).is_none())
    }
}

struct Down;

impl NonceStore for Down {
    type Error = std::io::Error;

    async fn insert(&self, _: &Fingerprint, _: &str, _: Timestamp) -> std::io::Result<bool> {
        Err(std::io::Error::other("the database is down"))
    }
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

/// A request as it arrives. Tests alter it after it was signed.
#[derive(Clone)]
struct Request {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Request {
    fn signed() -> Self {
        Self::signed_with(&params())
    }

    fn signed_with(params: &Params) -> Self {
        Self::signed_by(&SENDER, params)
    }

    fn signed_by(key: &SecretKey, params: &Params) -> Self {
        let (method, uri) = (Method::POST, Uri::from_static(PATH));
        let head = RequestHead {
            method: &method,
            uri: &uri,
        };
        let headers = key
            .sign_with(head, BODY, &RECEIVING.fingerprint(), params)
            .unwrap();
        Self {
            method,
            uri,
            headers,
            body: BODY.to_vec(),
        }
    }

    fn set(&mut self, name: HeaderName, value: &str) {
        self.headers
            .insert(name, HeaderValue::from_str(value).unwrap());
    }

    fn get(&self, name: &HeaderName) -> &str {
        self.headers[name].to_str().unwrap()
    }

    /// Edit one signature's member of a dictionary header.
    fn edit_member(&mut self, name: HeaderName, label: &str, edit: impl Fn(&str) -> String) {
        let members: Vec<String> = self
            .get(&name)
            .split(", ")
            .filter_map(|member| {
                let (key, value) = member.split_once('=').unwrap();
                if key != label {
                    return Some(member.to_owned());
                }
                let edited = edit(value);
                (!edited.is_empty()).then(|| format!("{key}={edited}"))
            })
            .collect();
        self.set(name, &members.join(", "));
    }

    fn head(&self, receiver: &SecretKey, now: i64) -> Result<PendingRequest, VerifyError> {
        let head = RequestHead {
            method: &self.method,
            uri: &self.uri,
        };
        Verifier::new(receiver.fingerprint()).verify_head(head, &self.headers, at(now), |signer| {
            (*signer == SENDER.fingerprint()).then(|| SENDER.public_key())
        })
    }

    async fn verify(&self, now: i64, nonces: &Nonces) -> Result<VerifiedRequest, VerifyError> {
        self.head(&RECEIVING, now)?
            .verify_body(&self.body, at(now), nonces)
            .await
    }

    /// The refusal of this request by the server it was signed for.
    async fn refusal(&self) -> VerifyError {
        self.verify(NOW, &Nonces::default()).await.unwrap_err()
    }
}

fn params() -> Params {
    Params {
        created: NOW,
        expires: NOW + MAX_LIFETIME_SECS,
        nonce: "AAECAwQFBgcICQoLDA0ODw".into(),
        signer: SENDER.fingerprint(),
    }
}

#[tokio::test]
async fn a_signed_request_names_its_peer() {
    let method = Method::GET;
    let uri = Uri::from_static("/v1/peer/list");
    let head = RequestHead {
        method: &method,
        uri: &uri,
    };
    let headers = SENDER
        .sign_request(head, b"", &RECEIVING.fingerprint(), at(NOW))
        .unwrap();
    let request = Request {
        headers,
        body: Vec::new(),
        method,
        uri,
    };
    let verified = request.verify(NOW, &Nonces::default()).await.unwrap();
    assert_eq!(verified.peer, SENDER.fingerprint());
}

#[tokio::test]
async fn another_server_refuses_a_request_signed_for_this_one() {
    let mut request = Request::signed();
    assert!(matches!(
        request.head(&OTHER, NOW),
        Err(VerifyError::WrongReceiver)
    ));
    // Nor does renaming the receiver help: its name is signed.
    request.set(RECEIVER, &OTHER.fingerprint().to_string());
    assert!(matches!(
        request.head(&OTHER, NOW),
        Err(VerifyError::InvalidSignature(_))
    ));
}

#[tokio::test]
async fn an_altered_component_breaks_the_signature() {
    let signed = Request::signed();
    let mut method = signed.clone();
    method.method = Method::PUT;
    let mut path = signed.clone();
    path.uri = Uri::from_static("/api/v1/peer/links/end?a=1&b=2");
    let mut query = signed.clone();
    query.uri = Uri::from_static("/api/v1/peer/events?a=1&b=3");
    let mut no_query = signed.clone();
    no_query.uri = Uri::from_static("/api/v1/peer/events");
    let mut digest = signed.clone();
    digest.body = b"another body".to_vec();
    digest.set(CONTENT_DIGEST, &content_digest(&digest.body));
    for (what, request) in [
        ("method", method),
        ("path", path),
        ("query", query),
        ("no query", no_query),
        ("digest", digest),
    ] {
        let refusal = request.refusal().await;
        assert!(
            matches!(refusal, VerifyError::InvalidSignature(_)),
            "{what}: {refusal}"
        );
    }
}

#[tokio::test]
async fn an_altered_parameter_breaks_the_signature() {
    let edits = [
        (format!("created={NOW}"), format!("created={}", NOW + 1)),
        (
            format!("expires={}", NOW + 60),
            format!("expires={}", NOW + 59),
        ),
        ("AAECAwQF".into(), "BBECAwQF".into()),
    ];
    for (from, to) in edits {
        let mut request = Request::signed();
        let altered = request.get(&SIGNATURE_INPUT).replace(&from, &to);
        assert_ne!(altered, request.get(&SIGNATURE_INPUT));
        request.set(SIGNATURE_INPUT, &altered);
        let refusal = request.refusal().await;
        assert!(
            matches!(refusal, VerifyError::InvalidSignature(_)),
            "{to}: {refusal}"
        );
    }
}

#[tokio::test]
async fn both_signatures_have_to_verify() {
    let signed = Request::signed();
    let foreign = Request::signed_by(&OTHER, &params());
    for algorithm in ALGORITHMS {
        let label = algorithm.label();

        // Left out altogether, or of either header alone.
        for names in [
            vec![SIGNATURE, SIGNATURE_INPUT],
            vec![SIGNATURE],
            vec![SIGNATURE_INPUT],
        ] {
            let mut missing = signed.clone();
            for name in names {
                missing.edit_member(name, label, |_| String::new());
            }
            let refusal = missing.refusal().await;
            assert!(
                matches!(refusal, VerifyError::MissingSignature(a) if a == algorithm),
                "{label}: {refusal}"
            );
        }

        // By another key, damaged, or empty.
        let by_other = foreign
            .get(&SIGNATURE)
            .split(", ")
            .find_map(|member| member.strip_prefix(&format!("{label}=")))
            .unwrap()
            .to_owned();
        let damage = |value: &str| {
            let first = if &value[1..2] == "A" { "B" } else { "A" };
            format!(":{first}{}", &value[2..])
        };
        let edits: [&dyn Fn(&str) -> String; 3] =
            [&|_| by_other.clone(), &damage, &|_| "::".to_owned()];
        for edit in edits {
            let mut wrong = signed.clone();
            wrong.edit_member(SIGNATURE, label, edit);
            let refusal = wrong.refusal().await;
            assert!(
                matches!(refusal, VerifyError::InvalidSignature(a) if a == algorithm),
                "{label}: {refusal}"
            );
        }

        // Not a byte sequence, or one with parameters.
        for value in ["1", "()", ":AAAA:;a=1"] {
            let mut odd = signed.clone();
            odd.edit_member(SIGNATURE, label, |_| value.to_owned());
            let refusal = odd.refusal().await;
            assert!(
                matches!(&refusal, VerifyError::MalformedHeader(name) if name == SIGNATURE),
                "{label}: {refusal}"
            );
        }
    }

    // One signature cannot stand in for the other.
    let mut twice = signed.clone();
    let ed25519 = twice.get(&SIGNATURE).split(", ").next().unwrap()["ed25519=".len()..].to_owned();
    twice.edit_member(SIGNATURE, "ml-dsa-65", |_| ed25519.clone());
    assert!(matches!(
        twice.refusal().await,
        VerifyError::InvalidSignature(Algorithm::MlDsa65)
    ));
}

#[tokio::test]
async fn signatures_of_two_requests_do_not_combine() {
    let mut mixed = Request::signed();
    let later = Request::signed_with(&Params {
        nonce: "DxAREhMUFRYXGBkaGxwdHg".into(),
        ..params()
    });
    for name in [SIGNATURE, SIGNATURE_INPUT] {
        let ml_dsa_65 = later.get(&name).split_once(", ml-dsa-65=").unwrap().1;
        mixed.edit_member(name, "ml-dsa-65", |_| ml_dsa_65.to_owned());
    }
    assert!(matches!(
        mixed.refusal().await,
        VerifyError::MismatchedSignatures
    ));
}

#[tokio::test]
async fn a_request_is_valid_only_in_its_window() {
    let request = Request::signed();
    let verify = |now| {
        let request = request.clone();
        async move { request.verify(now, &Nonces::default()).await }
    };
    let expires = NOW + MAX_LIFETIME_SECS;
    assert!(verify(NOW - CLOCK_SKEW_SECS).await.is_ok());
    assert!(verify(expires + CLOCK_SKEW_SECS).await.is_ok());
    assert!(matches!(
        verify(NOW - CLOCK_SKEW_SECS - 1).await,
        Err(VerifyError::NotYetValid)
    ));
    assert!(matches!(
        verify(expires + CLOCK_SKEW_SECS + 1).await,
        Err(VerifyError::Expired)
    ));

    for lifetime in [-1, 0, MAX_LIFETIME_SECS + 1] {
        let request = Request::signed_with(&Params {
            expires: NOW + lifetime,
            ..params()
        });
        assert!(matches!(
            request.refusal().await,
            VerifyError::InvalidLifetime
        ));
    }
}

#[tokio::test]
async fn a_request_that_expires_while_its_body_arrives_is_refused() {
    let request = Request::signed();
    let late = at(NOW + MAX_LIFETIME_SECS + CLOCK_SKEW_SECS + 1);
    let pending = request.head(&RECEIVING, NOW).unwrap();
    assert!(matches!(
        pending
            .verify_body(BODY, late, &Nonces::default())
            .await
            .unwrap_err(),
        VerifyError::Expired
    ));
}

#[tokio::test]
async fn a_replayed_request_is_refused() {
    let nonces = Nonces::default();
    let request = Request::signed();
    assert!(request.verify(NOW, &nonces).await.is_ok());
    let last = NOW + MAX_LIFETIME_SECS + CLOCK_SKEW_SECS;
    assert!(matches!(
        request.verify(last, &nonces).await,
        Err(VerifyError::Replayed)
    ));
    // The record outlives the last moment the request could be accepted.
    for keep_until in nonces.0.lock().unwrap().values() {
        assert!(*keep_until > at(last));
    }

    let refusal = request
        .head(&RECEIVING, NOW)
        .unwrap()
        .verify_body(BODY, at(NOW), &Down)
        .await
        .unwrap_err();
    assert!(matches!(refusal, VerifyError::NonceStore(_)));
}

#[tokio::test]
async fn a_mismatched_body_is_refused_and_spends_no_nonce() {
    let nonces = Nonces::default();
    let request = Request::signed();
    for body in [&b""[..], b"{}", b"{\"link\":\"x\"} "] {
        let mut altered = request.clone();
        altered.body = body.to_vec();
        assert!(matches!(
            altered.verify(NOW, &nonces).await,
            Err(VerifyError::BodyMismatch)
        ));
    }
    assert!(request.verify(NOW, &nonces).await.is_ok());
}

#[tokio::test]
async fn an_unknown_server_is_refused() {
    let stranger = Params {
        signer: OTHER.fingerprint(),
        ..params()
    };
    let request = Request::signed_by(&OTHER, &stranger);
    assert!(matches!(request.refusal().await, VerifyError::UnknownPeer));

    // A lookup that answers with the wrong key is no better.
    let head = RequestHead {
        method: &request.method,
        uri: &request.uri,
    };
    let verdict =
        Verifier::new(RECEIVING.fingerprint()).verify_head(head, &request.headers, at(NOW), |_| {
            Some(SENDER.public_key())
        });
    assert!(matches!(verdict, Err(VerifyError::UnknownPeer)));
}

#[tokio::test]
async fn only_this_protocol_is_accepted() {
    let signed = Request::signed();
    let input = signed.get(&SIGNATURE_INPUT).to_owned();
    let refusal = |input: String| {
        let mut request = signed.clone();
        request.set(SIGNATURE_INPUT, &input);
        async move { request.refusal().await }
    };
    for tag in ["\"stacks-link-v2\"", "\"\"", "1"] {
        let other = input.replace("\"stacks-link-v1\"", tag);
        assert!(matches!(
            refusal(other).await,
            VerifyError::UnsupportedProtocol
        ));
    }
    for (from, to) in [
        // Fewer, more, or reordered components.
        ("\"@query\" ", ""),
        ("\"@query\" ", "\"@query\" \"@authority\" "),
        ("\"@method\" \"@path\"", "\"@path\" \"@method\""),
        ("\"@query\"", "\"@query\";req"),
        // Another algorithm name, parameter or type.
        ("alg=\"ed25519\"", "alg=\"stacks-link-ml-dsa-65\""),
        (";alg=", ";extra=1;alg="),
        ("created=1", "created=\"1\";old=1"),
        ("nonce=\"AAEC", "nonce=\"AA"),
        ("keyid=\"sha256:", "keyid=\""),
    ] {
        let altered = input.replace(from, to);
        assert_ne!(altered, input, "{from}");
        let refusal = refusal(altered).await;
        assert!(
            matches!(&refusal, VerifyError::MalformedHeader(name) if name == SIGNATURE_INPUT),
            "{to}: {refusal}"
        );
    }

    // A signature somebody else added is ignored.
    let mut proxied = signed.clone();
    proxied.set(SIGNATURE_INPUT, &format!("{input}, proxy=(\"@method\")"));
    let signatures = format!("{}, proxy=:AAAA:", signed.get(&SIGNATURE));
    proxied.set(SIGNATURE, &signatures);
    assert!(proxied.verify(NOW, &Nonces::default()).await.is_ok());
}

#[tokio::test]
async fn each_header_is_sent_once() {
    for name in [CONTENT_DIGEST, RECEIVER, SIGNATURE_INPUT, SIGNATURE] {
        let mut missing = Request::signed();
        let value = missing.headers.remove(&name).unwrap();
        assert!(matches!(
            missing.refusal().await,
            VerifyError::MissingHeader(header) if header == name
        ));
        let mut twice = Request::signed();
        twice.headers.append(&name, value);
        assert!(matches!(
            twice.refusal().await,
            VerifyError::MalformedHeader(header) if header == name
        ));
    }
    let mut long = Request::signed();
    let padded = format!("{}, a={}", long.get(&SIGNATURE), "1".repeat(MAX_HEADER_LEN));
    long.set(SIGNATURE, &padded);
    assert!(matches!(
        long.refusal().await,
        VerifyError::MalformedHeader(name) if name == SIGNATURE
    ));
    for digest in ["", "sha-256=:AAAA:", "sha-512=:AAAA:", "sha-256=1"] {
        let mut odd = Request::signed();
        odd.set(CONTENT_DIGEST, digest);
        assert!(matches!(
            odd.refusal().await,
            VerifyError::MalformedHeader(name) if name == CONTENT_DIGEST
        ));
    }
}

#[test]
fn a_refusal_quotes_nothing_from_the_request() {
    let mut request = Request::signed();
    request.set(SIGNATURE_INPUT, "hunter2=(");
    let error = request.head(&RECEIVING, NOW).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("hunter2"));
}

/// Header values near what the protocol sends, and arbitrary bytes.
fn hostile_value() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::collection::vec(any::<u8>(), 0..300),
        r#"(ed25519|ml-dsa-65|[a-z]{1,3})=(\(("@?[a-z-]{0,9}"[ ;]?){0,6}\)?|:[A-Za-z0-9+/=]{0,40}:?)(;(created|expires|nonce|alg|keyid|tag)=(-?[0-9]{0,17}|"[ -~]{0,30}"?|:[A-Z]{0,4}:)){0,7}(, .{0,20})?"#
            .prop_map(String::into_bytes),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Whatever the four headers hold, a request nobody signed is refused.
    #[test]
    fn hostile_headers_never_panic(
        values in prop::array::uniform4(prop::option::of(hostile_value())),
        now in any::<i32>(),
    ) {
        let mut request = Request::signed();
        let mut altered = false;
        let names = [CONTENT_DIGEST, RECEIVER, SIGNATURE_INPUT, SIGNATURE];
        for (name, value) in names.into_iter().zip(values) {
            if let Some(value) = value.and_then(|bytes| HeaderValue::from_bytes(&bytes).ok()) {
                altered |= request.headers[&name] != value;
                request.headers.insert(name, value);
            }
        }
        if altered {
            prop_assert!(request.head(&RECEIVING, NOW).is_err());
        }
        // Any clock will do, too.
        let _ = request.head(&RECEIVING, i64::from(now));
    }

    /// One edit anywhere in a real `Signature-Input` never panics, and is
    /// accepted only where the edit means nothing.
    #[test]
    fn an_edited_signature_input_never_panics(
        position in any::<prop::sample::Index>(),
        length in 0..12_usize,
        inserted in "[ -~]{0,8}",
    ) {
        let mut request = Request::signed();
        let input = request.get(&SIGNATURE_INPUT).to_owned();
        let start = position.index(input.len());
        let end = (start + length).min(input.len());
        let edited = format!("{}{inserted}{}", &input[..start], &input[end..]);
        request.set(SIGNATURE_INPUT, &edited);
        if let Ok(pending) = request.head(&RECEIVING, NOW) {
            prop_assert_eq!(pending.params, params());
        }
    }

    #[test]
    fn hostile_keys_never_panic(text in ".{0,200}", bytes in prop::collection::vec(any::<u8>(), 0..2100)) {
        prop_assert!(text.parse::<Fingerprint>().is_err());
        prop_assert!(SecretKey::from_encoded(&text).is_err());
        let prefixed = format!("stacks-link-sk1_{text}");
        prop_assert!(SecretKey::from_encoded(&prefixed).is_err());
        prop_assert!(PublicKey::from_halves(&bytes, &bytes).is_err());
    }
}
