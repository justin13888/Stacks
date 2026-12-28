//! A Beam server, as far as Stacks can tell: a key it publishes, and requests
//! signed with it.

use std::sync::Arc;

use api::app::App;
use jiff::{SignedDuration, Timestamp};
use kynos::http::{Method, Uri};
use kynos::test::TestRequest;
use stacks_core::config::models::{BeamServerConfig, LinkConfig};
use stacks_core::peers::Peers;
use stacks_link::{Fingerprint, RequestHead, SecretKey};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::Env;

/// The type of the 401 the protocol specifies.
pub const SIGNATURE_REFUSED: &str =
    "https://github.com/justin13888/Stacks/blob/master/docs/peer-protocol.md#signature-refused";

/// A Beam server.
pub struct Beam {
    pub name: String,
    pub key: SecretKey,
    pub server: MockServer,
}

impl Beam {
    /// One that answers with its key.
    pub async fn start(name: &str) -> Self {
        let beam = Self::silent(name).await;
        beam.publish(&beam.key).await;
        beam
    }

    /// One that has nothing at its key's address yet: every check is a 404.
    pub async fn silent(name: &str) -> Self {
        let (key, _) = SecretKey::generate().expect("a key");
        Self {
            name: name.to_owned(),
            key,
            server: MockServer::start().await,
        }
    }

    /// Answer with `key` from now on, in place of anything before.
    pub async fn publish(&self, key: &SecretKey) {
        self.answer(ResponseTemplate::new(200).set_body_json(key.public_key().document()))
            .await;
    }

    pub async fn answer(&self, response: ResponseTemplate) {
        self.server.reset().await;
        Mock::given(method("GET"))
            .and(path("/v1/peer/key"))
            .respond_with(response)
            .mount(&self.server)
            .await;
    }

    /// The administrator's entry for it.
    pub fn config(&self) -> BeamServerConfig {
        BeamServerConfig {
            name: self.name.clone(),
            address: format!("https://{}.example.test", self.name.to_lowercase()),
            server_address: Some(self.server.uri()),
            allow_http: true,
            fingerprint: self.key.fingerprint().to_string(),
        }
    }

    /// `request` as this server signs it, for the server `receiver` names,
    /// `ago` before now.
    pub fn sign<'c>(
        &self,
        request: TestRequest<'c, App>,
        (method, target): (&str, &str),
        body: &[u8],
        receiver: &Fingerprint,
        ago: SignedDuration,
    ) -> TestRequest<'c, App> {
        let method = Method::from_bytes(method.as_bytes()).expect("a method");
        let uri: Uri = target.parse().expect("a target");
        let head = RequestHead {
            method: &method,
            uri: &uri,
        };
        let headers = self
            .key
            .sign_request(head, body, receiver, Timestamp::now() - ago)
            .expect("a signature");
        headers.iter().fold(request, |request, (name, value)| {
            request.header(name.as_str(), value.to_str().expect("text"))
        })
    }
}

/// A configuration with a new key for this server that trusts `beams`.
pub fn trusting(beams: &[&Beam]) -> LinkConfig {
    let (_, secret) = SecretKey::generate().expect("a key");
    LinkConfig {
        key: Some(secret.expose().to_owned()),
        beam_servers: beams.iter().map(|beam| beam.config()).collect(),
    }
}

impl Env {
    /// Configure one Beam server, which is up, as [`Env::beam`].
    pub async fn connect_beam(&mut self) {
        let beam = Beam::start("Den").await;
        self.start_with(&trusting(&[&beam]));
        self.beam = Some(beam);
    }

    /// What this server knows of its peers right after a start with `config`:
    /// nothing but what the database remembers. For clients built from here.
    pub fn start_with(&mut self, config: &LinkConfig) {
        self.peers = Arc::new(Peers::new(config).expect("a usable configuration"));
    }

    /// The fingerprint of this server's own key.
    pub fn fingerprint(&self) -> Fingerprint {
        self.peers.public_key().expect("a link key").fingerprint()
    }

    /// `request` as [`Env::beam`] signs it for this server, now.
    pub fn sign<'c>(
        &self,
        request: TestRequest<'c, App>,
        method: &str,
        target: &str,
        body: &[u8],
    ) -> TestRequest<'c, App> {
        let beam = self.beam.as_ref().expect("a Beam server");
        beam.sign(
            request,
            (method, target),
            body,
            &self.fingerprint(),
            SignedDuration::ZERO,
        )
    }
}
