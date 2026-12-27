//! A mock provider that enforces the FAPI 2.0 Security Profile the way
//! symbolon does for an app with a key: it takes no client secret, no
//! authorization request that was not pushed, no JWT twice, and no code
//! without a DPoP proof.
//!
//! It verifies signatures through `openidconnect`, not through the code
//! Stacks signs with.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::Utc;
use openidconnect::core::{
    CoreEdDsaPrivateSigningKey, CoreJsonWebKey, CoreJsonWebKeySet, CoreJwsSigningAlgorithm,
};
use openidconnect::{JsonWebKey as _, JsonWebKeyId, PrivateSigningKey as _};
use serde_json::{Value, json};
use sha2::Digest as _;
use stacks_core::config::models::{ClientCredential, OidcConfig};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::{CLIENT_ID, NextLogin, REDIRECT_URI, form, id_token, rs256_id_token, signing_key};

pub const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// A new Ed25519 private key as PKCS #8 PEM.
pub fn key_pem() -> String {
    // The DER of RFC 8410 section 7 up to the key's 32 bytes.
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend(rand::random::<[u8; 32]>());
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der)
    )
}

/// The configuration of a client that signs in with the key `pem`.
pub fn config(issuer: &str, pem: &str) -> OidcConfig {
    OidcConfig {
        issuer: issuer.to_owned(),
        client_id: CLIENT_ID.to_owned(),
        credential: ClientCredential::Key(pem.to_owned()),
        redirect_uri: REDIRECT_URI.to_owned(),
        internal_issuer: None,
    }
}

/// The public half of `pem` as a DPoP header's `jwk`.
pub fn public_jwk(pem: &str) -> Value {
    let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(pem, None).expect("an Ed25519 key");
    let jwk = serde_json::to_value(key.as_verification_key()).expect("a JWK");
    json!({ "kty": jwk["kty"], "crv": jwk["crv"], "x": jwk["x"] })
}

/// Sign a JWT with the key `pem`, whatever it says.
pub fn sign(pem: &str, header: &Value, claims: &Value) -> String {
    let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(pem, None).expect("an Ed25519 key");
    let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let message = format!("{}.{}", part(header), part(claims));
    let signature = key
        .sign(&CoreJwsSigningAlgorithm::EdDsa, message.as_bytes())
        .expect("a signature");
    format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// A JWT's header and claims, once `key` (or the key in its own header)
/// verifies it.
fn verified(jwt: &str, key: Option<&CoreJsonWebKey>) -> Option<(Value, Value)> {
    let (message, signature) = jwt.rsplit_once('.')?;
    let (header, claims) = message.split_once('.')?;
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).ok();
    let header: Value = serde_json::from_slice(&decode(header)?).ok()?;
    let claims: Value = serde_json::from_slice(&decode(claims)?).ok()?;
    if header["alg"] != "EdDSA" {
        return None;
    }
    let own: Option<CoreJsonWebKey> = serde_json::from_value(header["jwk"].clone()).ok();
    key.or(own.as_ref())?
        .verify_signature(
            &CoreJwsSigningAlgorithm::EdDsa,
            message.as_bytes(),
            &decode(signature)?,
        )
        .ok()?;
    Some((header, claims))
}

/// What the browser brings back from a sign-in.
#[derive(Debug)]
pub struct Callback {
    pub code: String,
    pub state: String,
    pub iss: String,
}

struct Issued {
    nonce: String,
    challenge: String,
    next: NextLogin,
}

#[derive(Default)]
struct State {
    /// The `jti`s of every assertion and proof taken so far.
    used: HashSet<String>,
    pushed: HashMap<String, HashMap<String, String>>,
    codes: HashMap<String, Issued>,
    /// Refuse a DPoP proof that does not carry this nonce.
    nonce: Option<String>,
    /// Name that nonce when refusing. A provider that keeps asking for
    /// another never lets the client through.
    nonce_moves: bool,
    token_type: Option<&'static str>,
    /// Sign id_tokens with RS256, which the profile forbids.
    rs256: bool,
    counter: usize,
}

struct Provider {
    issuer: String,
    /// The client's public key, registered in the form Stacks shows it in.
    client_key: CoreJsonWebKey,
    /// What the provider signs id_tokens with.
    key: CoreEdDsaPrivateSigningKey,
    state: Mutex<State>,
}

type Refused = (u16, &'static str);

impl Provider {
    fn authenticate(&self, request: &Request, state: &mut State) -> Result<(), Refused> {
        const NO: Refused = (401, "invalid_client");
        let fields = form(&request.body);
        if request.headers.contains_key("authorization") || fields.contains_key("client_secret") {
            return Err(NO);
        }
        if fields.get("client_assertion_type").map(String::as_str) != Some(ASSERTION_TYPE) {
            return Err(NO);
        }
        let assertion = fields.get("client_assertion").ok_or(NO)?;
        let (_, claims) = verified(assertion, Some(&self.client_key)).ok_or(NO)?;
        let now = Utc::now().timestamp();
        let lives = claims["exp"].as_i64().map(|exp| exp - now);
        if claims["iss"] != CLIENT_ID
            || claims["sub"] != CLIENT_ID
            // One string: a list is refused even when it holds the issuer.
            || claims["aud"] != self.issuer.as_str()
            || !lives.is_some_and(|secs| (1..=120).contains(&secs))
        {
            return Err(NO);
        }
        let jti = claims["jti"].as_str().ok_or(NO)?;
        if !state.used.insert(format!("assertion {jti}")) {
            return Err(NO);
        }
        Ok(())
    }

    fn prove(&self, request: &Request, state: &mut State) -> Result<(), Refused> {
        const NO: Refused = (400, "invalid_dpop_proof");
        let mut proofs = request.headers.get_all("dpop").iter();
        let (Some(proof), None) = (proofs.next(), proofs.next()) else {
            return Err(NO);
        };
        let (header, claims) = verified(proof.to_str().map_err(|_| NO)?, None).ok_or(NO)?;
        let age = claims["iat"]
            .as_i64()
            .map(|iat| Utc::now().timestamp() - iat);
        if header["typ"] != "dpop+jwt"
            || header["jwk"].get("d").is_some()
            || claims["htm"] != "POST"
            || claims["htu"] != format!("{}/token", self.issuer)
            || !age.is_some_and(|secs| (-30..60).contains(&secs))
        {
            return Err(NO);
        }
        let jti = claims["jti"].as_str().ok_or(NO)?;
        if !state.used.insert(format!("proof {jti}")) {
            return Err(NO);
        }
        if state.nonce.is_some() && claims["nonce"].as_str() != state.nonce.as_deref() {
            return Err((400, "use_dpop_nonce"));
        }
        Ok(())
    }

    fn push(&self, request: &Request) -> Result<ResponseTemplate, Refused> {
        let mut state = self.state.lock().expect("idp state");
        self.authenticate(request, &mut state)?;
        state.counter += 1;
        let uri = format!("urn:ietf:params:oauth:request_uri:{}", state.counter);
        state.pushed.insert(uri.clone(), form(&request.body));
        Ok(ResponseTemplate::new(201)
            .set_body_json(json!({ "request_uri": uri, "expires_in": 60 })))
    }

    fn token(&self, request: &Request) -> Result<ResponseTemplate, Refused> {
        let mut state = self.state.lock().expect("idp state");
        self.authenticate(request, &mut state)?;
        self.prove(request, &mut state)?;
        let fields = form(&request.body);
        let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
        let challenge = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(field("code_verifier")));
        let matches = state
            .codes
            .get(&field("code"))
            .is_some_and(|issued| issued.challenge == challenge);
        if !matches || field("redirect_uri") != REDIRECT_URI {
            return Err((400, "invalid_grant"));
        }
        let issued = state.codes.remove(&field("code")).expect("the code");
        let id_token = if state.rs256 {
            rs256_id_token(&self.issuer, issued.nonce, &issued.next)
        } else {
            let alg = CoreJwsSigningAlgorithm::EdDsa;
            id_token(&self.issuer, issued.nonce, &issued.next, &self.key, alg)
        };
        Ok(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "an-access-token",
            "token_type": state.token_type.unwrap_or("DPoP"),
            "expires_in": 300,
            "id_token": id_token,
        })))
    }
}

struct Endpoint {
    provider: Arc<Provider>,
    answer: fn(&Provider, &Request) -> Result<ResponseTemplate, Refused>,
}

impl Respond for Endpoint {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let (status, error) = match (self.answer)(&self.provider, request) {
            Ok(answer) => return answer,
            Err(refused) => refused,
        };
        let refusal = ResponseTemplate::new(status).set_body_json(json!({ "error": error }));
        let mut state = self.provider.state.lock().expect("idp state");
        if error != "use_dpop_nonce" {
            return refusal;
        }
        if state.nonce_moves {
            state.counter += 1;
            state.nonce = Some(format!("nonce-{}", state.counter));
        }
        match (&state.nonce, state.nonce_moves) {
            // Not the one it wants.
            (Some(nonce), true) => refusal.insert_header("DPoP-Nonce", format!("old-{nonce}")),
            (Some(nonce), false) => refusal.insert_header("DPoP-Nonce", nonce.as_str()),
            (None, _) => refusal,
        }
    }
}

pub struct StrictIdp {
    pub server: MockServer,
    provider: Arc<Provider>,
}

impl StrictIdp {
    /// A provider where the client registered `client_jwk`.
    pub async fn start(client_jwk: &str) -> Self {
        Self::start_with(client_jwk, |_| {}).await
    }

    /// The same, publishing the metadata `edit` leaves and going by the
    /// `issuer` in it.
    pub async fn start_with(client_jwk: &str, edit: impl FnOnce(&mut Value)) -> Self {
        let server = MockServer::start().await;
        let issuer = server.uri();
        let mut metadata = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/auth"),
            "token_endpoint": format!("{issuer}/token"),
            "pushed_authorization_request_endpoint": format!("{issuer}/par"),
            "require_pushed_authorization_requests": true,
            "jwks_uri": format!("{issuer}/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["EdDSA", "RS256"],
            "token_endpoint_auth_methods_supported": ["private_key_jwt"],
            "token_endpoint_auth_signing_alg_values_supported": ["EdDSA"],
            "dpop_signing_alg_values_supported": ["EdDSA"],
            "authorization_response_iss_parameter_supported": true,
        });
        edit(&mut metadata);
        let issuer = metadata["issuer"].as_str().expect("an issuer").to_owned();
        let get = |at: &str, body: Value| {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
        };
        get("/.well-known/openid-configuration", metadata)
            .mount(&server)
            .await;
        let kid = Some(JsonWebKeyId::new("ed".to_owned()));
        let key =
            CoreEdDsaPrivateSigningKey::from_ed25519_pem(&key_pem(), kid).expect("an Ed25519 key");
        let jwks = CoreJsonWebKeySet::new(vec![
            key.as_verification_key(),
            signing_key(0).as_verification_key(),
        ]);
        get("/keys", serde_json::to_value(&jwks).expect("a key set"))
            .mount(&server)
            .await;
        let provider = Arc::new(Provider {
            issuer,
            client_key: serde_json::from_str(client_jwk).expect("a JSON Web Key"),
            key,
            state: Mutex::default(),
        });
        let post = |at: &str, answer| {
            Mock::given(method("POST"))
                .and(path(at))
                .respond_with(Endpoint {
                    provider: Arc::clone(&provider),
                    answer,
                })
        };
        post("/par", Provider::push).mount(&server).await;
        post("/token", Provider::token).mount(&server).await;
        Self { server, provider }
    }

    pub fn issuer(&self) -> String {
        self.provider.issuer.clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.provider.state.lock().expect("idp state")
    }

    /// Demand a nonce in every DPoP proof from now on. With `moves`, the one
    /// it names is never the one it wants.
    pub fn demand_nonce(&self, moves: bool) {
        let mut state = self.state();
        state.nonce = Some("a-nonce".to_owned());
        state.nonce_moves = moves;
    }

    /// Answer the token endpoint with this `token_type`.
    pub fn issue_type(&self, token_type: &'static str) {
        self.state().token_type = Some(token_type);
    }

    /// Sign id_tokens with RS256 from now on, as the metadata says it may.
    pub fn sign_with_rs256(&self) {
        self.state().rs256 = true;
    }

    /// How many requests reached `at`.
    pub async fn requests(&self, at: &str) -> Vec<Request> {
        let all = self.server.received_requests().await.expect("recording");
        all.into_iter().filter(|r| r.url.path() == at).collect()
    }

    /// Sign someone in at the URL the browser was sent to, as the provider's
    /// own page would. Refuses a request that was not pushed.
    pub fn authorize(&self, url: &str, next: NextLogin) -> Result<Callback, String> {
        let url = reqwest::Url::parse(url).expect("an authorization URL");
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let mut names: Vec<&str> = query.keys().map(String::as_str).collect();
        names.sort_unstable();
        if names != ["client_id", "request_uri"] || query["client_id"] != CLIENT_ID {
            return Err(format!("the request was not pushed: {names:?}"));
        }
        let mut state = self.state();
        let request = state
            .pushed
            .remove(&query["request_uri"])
            .ok_or("no such pushed request")?;
        let field = |name: &str| request.get(name).cloned().unwrap_or_default();
        if field("response_type") != "code"
            || field("client_id") != CLIENT_ID
            || field("redirect_uri") != REDIRECT_URI
            || field("code_challenge_method") != "S256"
        {
            return Err(format!("not a request this client may make: {request:?}"));
        }
        state.counter += 1;
        let code = format!("code-{}", state.counter);
        state.codes.insert(
            code.clone(),
            Issued {
                nonce: field("nonce"),
                challenge: field("code_challenge"),
                next,
            },
        );
        Ok(Callback {
            code,
            state: field("state"),
            iss: self.issuer(),
        })
    }
}
