use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Mutex;

use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::token::Token;
use crate::verify::{NonceStore, Verifier};
use crate::wire::{LinkAccount, LinkListKind, LinkTitle, LinkTitleIds};

struct Nonces(Mutex<HashSet<String>>);

impl NonceStore for Nonces {
    type Error = Infallible;

    async fn insert(&self, _: &Fingerprint, nonce: &str, _: Timestamp) -> Result<bool, Infallible> {
        Ok(self.0.lock().unwrap().insert(nonce.to_owned()))
    }
}

/// A peer, and a client of it.
struct Peer<P> {
    server: MockServer,
    key: SecretKey,
    caller: Arc<SecretKey>,
    client: Client<P>,
}

impl<P: PeerServer> Peer<P> {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let (key, _) = SecretKey::generate().unwrap();
        let caller = Arc::new(SecretKey::generate().unwrap().0);
        let client = Client::with_timeouts(
            Arc::clone(&caller),
            PeerAddress::allowing_http(&server.uri()).unwrap(),
            key.fingerprint(),
            Duration::from_secs(2),
            Duration::from_millis(500),
        )
        .unwrap();
        Self {
            server,
            key,
            caller,
            client,
        }
    }

    async fn answers(&self, verb: &str, at: &str, response: ResponseTemplate) {
        self.server.reset().await;
        Mock::given(method(verb))
            .and(path(at))
            .respond_with(response)
            .expect(1)
            .mount(&self.server)
            .await;
    }

    /// The one request the peer received verifies as this caller's.
    async fn received(&self) -> wiremock::Request {
        let mut requests = self.server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let request = requests.remove(0);
        let uri: Uri = request.url.as_str().parse().unwrap();
        let head = RequestHead {
            method: &request.method,
            uri: &uri,
        };
        let verified = Verifier::new(self.key.fingerprint())
            .verify_head(head, &request.headers, Timestamp::now(), |_| {
                Some(self.caller.public_key())
            })
            .unwrap()
            .verify_body(&request.body, Timestamp::now(), &Nonces(Mutex::default()))
            .await
            .unwrap();
        assert_eq!(verified.peer, self.caller.fingerprint());
        request
    }
}

fn json(value: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(value)
}

fn problem(status: u16, slug: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_json(serde_json::json!({ "type": format!("{}{slug}", problems::BASE) }))
}

fn account() -> LinkAccount {
    LinkAccount {
        id: "7".into(),
        display_name: "Ada".into(),
    }
}

#[tokio::test]
async fn every_beam_operation_is_signed_and_read() {
    let beam = Peer::<BeamServer>::start().await;
    let link = Uuid::new_v4();
    let code = Token::generate().unwrap();

    let answer = json(serde_json::json!({
        "account": { "id": "7", "display_name": "Ada", "colour": "new" },
        "expires_at": "2027-01-01T00:00:00Z",
    }));
    beam.answers("POST", "/v1/peer/pairings/lookup", answer)
        .await;
    let query = LookUpPairing { code: code.clone() };
    let pairing = beam.client.look_up_pairing(&query).await.unwrap();
    assert_eq!(pairing.account, account());
    let request = beam.received().await;
    assert_eq!(request.headers[CONTENT_TYPE], "application/json");
    assert_eq!(
        request.body_json::<serde_json::Value>().unwrap(),
        serde_json::json!({ "code": code.expose() })
    );

    let answer = json(serde_json::json!({ "account": account() }));
    beam.answers("POST", "/v1/peer/pairings/redeem", answer)
        .await;
    let redemption = RedeemPairing {
        code,
        link,
        account: account(),
    };
    let redeemed = beam.client.redeem_pairing(&redemption).await.unwrap();
    assert_eq!(redeemed.account, account());
    beam.received().await;

    let answer = json(serde_json::json!({
        "titles": [{ "index": 0, "url": "https://beam.example/media/1" }],
    }));
    beam.answers("POST", "/v1/peer/availability", answer).await;
    let query = AvailabilityQuery {
        link,
        titles: vec![LinkTitle::Movie {
            ids: LinkTitleIds::default(),
        }],
        episodes: false,
    };
    let available = beam.client.availability(&query).await.unwrap();
    assert_eq!(available.titles[0].url, "https://beam.example/media/1");
    assert!(available.titles[0].episodes.is_empty());
    beam.received().await;

    let batch = LinkEventBatch {
        link,
        events: Vec::new(),
    };
    beam.answers("POST", "/v1/peer/events", ResponseTemplate::new(204))
        .await;
    beam.client.deliver_events(&batch).await.unwrap();
    beam.received().await;
}

#[tokio::test]
async fn every_stacks_operation_is_signed_and_read() {
    let stacks = Peer::<StacksServer>::start().await;
    let link = Uuid::new_v4();

    let done = ResponseTemplate::new(204);
    stacks
        .answers("POST", "/api/v1/peer/pairings/confirm", done.clone())
        .await;
    let confirmation = ConfirmPairing {
        link,
        confirmation: Token::generate().unwrap(),
    };
    stacks.client.confirm_pairing(&confirmation).await.unwrap();
    stacks.received().await;

    stacks.answers("POST", "/api/v1/peer/links/end", done).await;
    stacks.client.end_link(&EndLink { link }).await.unwrap();
    stacks.received().await;

    let answer = json(serde_json::json!({ "states": [{ "index": 3, "plays": 2 }] }));
    stacks
        .answers("POST", "/api/v1/peer/watch-states", answer)
        .await;
    let query = WatchStateQuery {
        link,
        titles: Vec::new(),
    };
    let states = stacks.client.watch_states(&query).await.unwrap().states;
    assert_eq!((states[0].index, states[0].plays), (3, 2));
    stacks.received().await;

    let answer = json(serde_json::json!({ "items": [], "next_cursor": "c2" }));
    stacks.answers("GET", "/api/v1/peer/list", answer).await;
    let query = LinkListQuery {
        link,
        list: LinkListKind::Favourites,
        cursor: Some("a b&list=planned".into()),
        limit: Some(20),
    };
    let page = stacks.client.list(&query).await.unwrap();
    assert_eq!(page.next_cursor.as_deref(), Some("c2"));
    let request = stacks.received().await;
    assert_eq!(
        request.url.query().unwrap(),
        format!("link={link}&list=favourites&cursor=a+b%26list%3Dplanned&limit=20")
    );
    assert!(request.body.is_empty());
}

#[tokio::test]
async fn a_peer_key_is_accepted_only_by_its_fingerprint() {
    let peer = Peer::<BeamServer>::start().await;
    let document =
        |key: &SecretKey| ResponseTemplate::new(200).set_body_json(key.public_key().document());
    peer.answers("GET", "/v1/peer/key", document(&peer.key))
        .await;
    let key = peer.client.fetch_key().await.unwrap();
    assert_eq!(key.fingerprint(), peer.client.peer());
    let request = &peer.server.received_requests().await.unwrap()[0];
    assert!(!request.headers.contains_key("signature"));

    peer.answers("GET", "/v1/peer/key", document(&peer.caller))
        .await;
    assert!(matches!(
        peer.client.fetch_key().await,
        Err(ClientError::Key(KeyError::FingerprintMismatch { .. }))
    ));
    peer.answers("GET", "/v1/peer/key", json(serde_json::json!({})))
        .await;
    assert!(matches!(
        peer.client.fetch_key().await,
        Err(ClientError::InvalidResponse)
    ));
}

#[tokio::test]
async fn a_refusal_tells_the_caller_what_to_do() {
    let peer = Peer::<StacksServer>::start().await;
    let link = EndLink {
        link: Uuid::new_v4(),
    };
    let elsewhere = ResponseTemplate::new(410)
        .set_body_json(serde_json::json!({ "type": "https://example.com/#link-ended" }));
    type Expected = fn(&ClientError) -> bool;
    let cases: [(ResponseTemplate, Expected); 8] = [
        (problem(410, "link-ended"), |e| {
            matches!(e, ClientError::LinkEnded)
        }),
        (problem(403, "link-suspended"), |e| {
            matches!(e, ClientError::LinkSuspended)
        }),
        (problem(409, "link-pending"), |e| {
            matches!(e, ClientError::LinkPending)
        }),
        (problem(404, "pairing-refused"), |e| {
            matches!(e, ClientError::PairingRefused)
        }),
        (problem(401, "signature-refused"), |e| {
            matches!(e, ClientError::SignatureRefused)
        }),
        (elsewhere, |e| {
            matches!(e, ClientError::Status(StatusCode::GONE))
        }),
        (ResponseTemplate::new(503), |e| {
            matches!(e, ClientError::Status(StatusCode::SERVICE_UNAVAILABLE))
        }),
        (
            ResponseTemplate::new(200).set_delay(Duration::from_secs(5)),
            |e| matches!(e, ClientError::Timeout),
        ),
    ];
    for (response, expected) in cases {
        peer.answers("POST", "/api/v1/peer/links/end", response)
            .await;
        let error = peer.client.end_link(&link).await.unwrap_err();
        assert!(expected(&error), "{error:?}");
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let peer = Peer::<StacksServer>::start().await;
    let elsewhere = MockServer::start().await;
    let redirect = ResponseTemplate::new(307).insert_header("location", elsewhere.uri().as_str());
    peer.answers("POST", "/api/v1/peer/links/end", redirect)
        .await;
    let link = EndLink {
        link: Uuid::new_v4(),
    };
    assert!(matches!(
        peer.client.end_link(&link).await,
        Err(ClientError::Status(StatusCode::TEMPORARY_REDIRECT))
    ));
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_answer_is_read_up_to_the_limit() {
    let peer = Peer::<StacksServer>::start().await;
    let link = EndLink {
        link: Uuid::new_v4(),
    };
    let path = "/api/v1/peer/links/end";
    let body = |length| ResponseTemplate::new(200).set_body_bytes(vec![b' '; length]);
    peer.answers("POST", path, body(MAX_RESPONSE_LEN)).await;
    peer.client.end_link(&link).await.unwrap();
    peer.answers("POST", path, body(MAX_RESPONSE_LEN + 1)).await;
    assert!(matches!(
        peer.client.end_link(&link).await,
        Err(ClientError::ResponseTooLarge)
    ));
}

#[tokio::test]
async fn an_unreachable_peer_is_reported_without_the_url() {
    let caller = Arc::new(SecretKey::generate().unwrap().0);
    let peer = caller.fingerprint();
    // Nothing listens on port 1.
    let address = PeerAddress::allowing_http("http://127.0.0.1:1").unwrap();
    let client = Client::<StacksServer>::new(caller, address, peer).unwrap();
    let link = EndLink {
        link: Uuid::new_v4(),
    };
    let error = client.clone().end_link(&link).await.unwrap_err();
    assert!(matches!(error, ClientError::Unreachable(_)));
    assert!(!format!("{error} {error:?}").contains("/peer/links/end"));
}

#[test]
fn an_address_is_an_https_origin() {
    for address in [
        "https://beam.example",
        "https://beam.example/",
        "https://10.0.0.2:8443",
        "https://[fd00::1]",
    ] {
        PeerAddress::new(address).unwrap();
    }
    let refused = |address: &str| PeerAddress::new(address).unwrap_err();
    assert_eq!(refused("http://beam.example"), AddressError::NotHttps);
    assert_eq!(refused("ftp://beam.example"), AddressError::NotHttps);
    assert!(matches!(refused("beam"), AddressError::NotAUrl(_)));
    for address in [
        "https://beam.example/beam",
        "https://beam.example?a",
        "https://beam.example#a",
        "https://user@beam.example",
        "https://:secret@beam.example",
    ] {
        assert_eq!(refused(address), AddressError::NotAnOrigin, "{address}");
    }
    PeerAddress::allowing_http("http://beam.internal:8000").unwrap();
    assert_eq!(
        PeerAddress::allowing_http("ftp://beam.example").unwrap_err(),
        AddressError::NotHttps
    );
}

#[test]
fn a_link_is_used_only_under_the_peers_address() {
    let beam = PeerAddress::new("https://beam.example").unwrap();
    assert!(beam.contains("https://beam.example/media/1"));
    assert!(beam.contains("https://beam.example:443/media/1"));
    for link in [
        "https://beam.example.evil.test/media/1",
        "https://evil.test/https://beam.example/",
        "https://beam.example@evil.test/",
        "https://user@beam.example/",
        "https://beam.example:8443/media/1",
        "http://beam.example/media/1",
        "javascript:alert(1)",
        "//beam.example/media/1",
        "/media/1",
        "",
    ] {
        assert!(!beam.contains(link), "{link}");
    }
}
