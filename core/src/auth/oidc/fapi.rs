//! The strict sign-in mode, for providers that enforce the FAPI 2.0 Security
//! Profile. A client key in the configuration switches it on.
//!
//! - Stacks proves itself with `private_key_jwt` instead of a secret.
//! - The authorization request is pushed to the provider (RFC 9126), so the
//!   browser carries only the client id and a reference to it.
//! - The code is exchanged with a DPoP proof (RFC 9449), which binds the
//!   tokens to a key made for that one exchange. Stacks reads the id_token
//!   and uses no other token, so the key is dropped with them.
//! - The callback must name the provider (RFC 9207).
//! - The id_token must be signed with an algorithm the profile allows.

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use openidconnect::core::{
    CoreClientAuthMethod, CoreErrorResponseType, CoreJwsSigningAlgorithm, CoreTokenResponse,
};
use openidconnect::http::{HeaderValue, header};
use openidconnect::url::{Url, form_urlencoded};
use openidconnect::{
    AdditionalProviderMetadata, AsyncHttpClient, AuthorizationCode, HttpRequest, HttpResponse,
    OAuth2TokenResponse as _, PkceCodeVerifier, RequestTokenError, StandardErrorResponse,
};
use serde::{Deserialize, Serialize};

use super::key::{ALGORITHM, ClientKey};
use super::{Discovered, HttpFailure, OidcHttp, OidcProvider, ProviderDocument, SignInClient};
use crate::auth::AuthError;

const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// The algorithms a JWT may be signed with: FAPI 2.0 section 5.4.1.
const ALLOWED_ALGORITHMS: [CoreJwsSigningAlgorithm; 3] = [
    CoreJwsSigningAlgorithm::RsaSsaPssSha256,
    CoreJwsSigningAlgorithm::EcdsaP256Sha256,
    CoreJwsSigningAlgorithm::EdDsa,
];

/// The metadata the strict mode reads beyond OpenID Connect Discovery.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Extensions {
    /// RFC 9126 section 5.
    pub(super) pushed_authorization_request_endpoint: Option<String>,
    /// RFC 9449 section 5.1.
    dpop_signing_alg_values_supported: Option<Vec<String>>,
    /// RFC 9207 section 3.
    authorization_response_iss_parameter_supported: Option<bool>,
}

impl AdditionalProviderMetadata for Extensions {}

/// The algorithms an id_token may be signed with: those the provider lists
/// and the profile allows. RS256, which many list, is not among them.
pub(super) fn id_token_algorithms(document: &ProviderDocument) -> Vec<CoreJwsSigningAlgorithm> {
    let mut algorithms = document.id_token_signing_alg_values_supported().clone();
    algorithms.retain(|alg| ALLOWED_ALGORITHMS.contains(alg));
    algorithms
}

/// Refuse a provider whose metadata leaves out something the strict mode
/// relies on, naming everything that is missing.
pub(super) fn check_support(document: &ProviderDocument) -> Result<(), AuthError> {
    let extensions = document.additional_metadata();
    let mut missing = Vec::new();
    if !document
        .token_endpoint_auth_methods_supported()
        .is_some_and(|methods| methods.contains(&CoreClientAuthMethod::PrivateKeyJwt))
    {
        missing.push("private_key_jwt in token_endpoint_auth_methods_supported".to_owned());
    }
    if !document
        .token_endpoint_auth_signing_alg_values_supported()
        .is_some_and(|algs| algs.contains(&CoreJwsSigningAlgorithm::EdDsa))
    {
        missing.push(format!(
            "{ALGORITHM} in token_endpoint_auth_signing_alg_values_supported"
        ));
    }
    if !extensions
        .dpop_signing_alg_values_supported
        .as_ref()
        .is_some_and(|algs| algs.iter().any(|alg| alg == ALGORITHM))
    {
        missing.push(format!("{ALGORITHM} in dpop_signing_alg_values_supported"));
    }
    if extensions.pushed_authorization_request_endpoint.is_none() {
        missing.push("pushed_authorization_request_endpoint".to_owned());
    }
    if extensions.authorization_response_iss_parameter_supported != Some(true) {
        missing.push("authorization_response_iss_parameter_supported".to_owned());
    }
    if id_token_algorithms(document).is_empty() {
        missing.push("PS256, ES256 or EdDSA in id_token_signing_alg_values_supported".to_owned());
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(AuthError::UnsupportedProvider(format!(
        "signing in with WW_OIDC_CLIENT_KEY (an Ed25519 key, {ALGORITHM}) needs what the \
         metadata of {} does not list: {}",
        document.issuer().as_str(),
        missing.join(", ")
    )))
}

/// The provider's answer to a pushed request (RFC 9126 section 2.2).
#[derive(Deserialize)]
struct Pushed {
    request_uri: String,
}

impl OidcProvider {
    /// Push the request `authorize_url` describes, and return the URL that
    /// refers to it, which is all the browser gets to see.
    pub(super) async fn push(
        &self,
        key: &ClientKey,
        found: &Discovered,
        authorize_url: &Url,
    ) -> Result<Url, AuthError> {
        let unusable = |why: String| AuthError::IdentityProvider(format!("pushed request: {why}"));
        let endpoint = found
            .document
            .additional_metadata()
            .pushed_authorization_request_endpoint
            .as_deref()
            .ok_or_else(|| unusable("no endpoint for it".into()))?;
        // The parameters are what `openidconnect` added to the endpoint's
        // own address.
        let mut browser_url = found.document.authorization_endpoint().url().clone();
        let own = browser_url.query_pairs().count();
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(authorize_url.query_pairs().skip(own))
            .append_pair("client_assertion_type", ASSERTION_TYPE)
            .append_pair("client_assertion", &self.assertion(key, found))
            .finish();
        let request = openidconnect::http::Request::post(endpoint)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form.into_bytes())
            .map_err(|e| unusable(e.to_string()))?;
        let response = self
            .http
            .call(request)
            .await
            .map_err(|e| unusable(e.to_string()))?;
        if !response.status().is_success() {
            let refusal: Result<StandardErrorResponse<CoreErrorResponseType>, _> =
                serde_json::from_slice(response.body());
            return Err(unusable(match refusal {
                Ok(refusal) => format!("refused with {}: {refusal}", response.status()),
                Err(_) => format!("refused with {}", response.status()),
            }));
        }
        let pushed: Pushed = serde_json::from_slice(response.body())
            .map_err(|e| unusable(format!("unusable answer: {e}")))?;
        browser_url
            .query_pairs_mut()
            .append_pair("client_id", &self.config.client_id)
            .append_pair("request_uri", &pushed.request_uri);
        Ok(browser_url)
    }

    /// Exchange a code with the client assertion and a DPoP proof.
    ///
    /// A provider that wants its own nonce in the proof refuses the first
    /// request with `use_dpop_nonce` and names one; the exchange is then
    /// repeated once, with a new assertion and proof.
    pub(super) async fn exchange_bound(
        &self,
        key: &ClientKey,
        found: &Discovered,
        client: &SignInClient,
        code: &str,
        pkce_verifier: &str,
    ) -> Result<CoreTokenResponse, AuthError> {
        let binding = ClientKey::generate();
        let mut nonce: Option<String> = None;
        loop {
            let proof = binding.proof("POST", &found.token_endpoint, nonce.as_deref());
            let http = ProvingHttp {
                http: &self.http,
                proof: HeaderValue::from_str(&proof)
                    .map_err(|e| AuthError::IdentityProvider(format!("DPoP proof: {e}")))?,
                nonce: Mutex::new(None),
            };
            let outcome = client
                .exchange_code(AuthorizationCode::new(code.to_owned()))
                .map_err(|e| AuthError::IdentityProvider(format!("no token endpoint: {e}")))?
                .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier.to_owned()))
                .add_extra_param("client_assertion_type", ASSERTION_TYPE)
                .add_extra_param("client_assertion", self.assertion(key, found))
                .request_async(&http)
                .await;
            match outcome {
                // RFC 9449 section 5: any other type is not bound to the key.
                Ok(token) if token.token_type().as_ref().eq_ignore_ascii_case("DPoP") => {
                    return Ok(token);
                }
                Ok(_) => {
                    return Err(AuthError::LoginRejected(
                        "the provider issued a token that is not bound with DPoP".into(),
                    ));
                }
                Err(RequestTokenError::ServerResponse(refusal))
                    if nonce.is_none() && refusal.error().as_ref() == "use_dpop_nonce" =>
                {
                    nonce = http.nonce.into_inner().unwrap_or_default();
                    if nonce.is_none() {
                        return Err(AuthError::IdentityProvider(
                            "the provider asked for a DPoP nonce without sending one".into(),
                        ));
                    }
                }
                Err(e) => return Err(super::token_failure(e)),
            }
        }
    }

    fn assertion(&self, key: &ClientKey, found: &Discovered) -> String {
        key.assertion(&self.config.client_id, found.document.issuer().as_str())
    }
}

/// [`OidcHttp`] with a DPoP proof on the request. Keeps the nonce the
/// response names.
struct ProvingHttp<'a> {
    http: &'a OidcHttp,
    proof: HeaderValue,
    nonce: Mutex<Option<String>>,
}

impl<'c> AsyncHttpClient<'c> for ProvingHttp<'_> {
    type Error = HttpFailure;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpFailure>> + Send + 'c>>;

    fn call(&'c self, mut request: HttpRequest) -> Self::Future {
        request.headers_mut().insert("dpop", self.proof.clone());
        Box::pin(async move {
            let response = self.http.call(request).await?;
            let named = response.headers().get("dpop-nonce");
            if let (Some(value), Ok(mut nonce)) =
                (named.and_then(|v| v.to_str().ok()), self.nonce.lock())
            {
                *nonce = Some(value.to_owned());
            }
            Ok(response)
        })
    }
}
