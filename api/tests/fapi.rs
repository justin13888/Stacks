//! The strict sign-in mode, against a mock provider that enforces FAPI 2.0.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use api::sessions::{CurrentSession, LOGIN_COOKIE, OidcAuthorization};
use chrono::Utc;
use kynos::http::StatusCode;
use serde_json::{Value, json};
use stacks_core::auth::AuthError;
use stacks_core::auth::oidc::{AuthorizationRequest, ClientKey, OidcHttp, OidcProvider};
use stacks_core::config::models::{ClientCredential, OidcConfig};
use support::Env;
use support::idp::strict::{ASSERTION_TYPE, StrictIdp, config, key_pem, public_jwk, sign};
use support::idp::{CLIENT_ID, CLIENT_SECRET, NextLogin, REDIRECT_URI};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// The public key in the form Stacks shows it for registration.
fn shown(pem: &str) -> String {
    ClientKey::from_pem(pem).unwrap().public_jwk().to_string()
}

fn client(config: OidcConfig) -> OidcProvider {
    OidcProvider::new(config, OidcHttp::new(Duration::from_secs(5)).unwrap()).unwrap()
}

/// A strict provider, and Stacks' side of it.
async fn strict() -> (StrictIdp, OidcProvider, String) {
    let pem = key_pem();
    let idp = StrictIdp::start(&shown(&pem)).await;
    let stacks = client(config(&idp.issuer(), &pem));
    (idp, stacks, pem)
}

async fn exchange(
    stacks: &OidcProvider,
    begun: &AuthorizationRequest,
    code: &str,
    iss: Option<&str>,
) -> Result<String, AuthError> {
    stacks
        .exchange(code, iss, &begun.nonce, &begun.pkce_verifier)
        .await
        .map(|identity| identity.subject)
}

#[tokio::test]
async fn a_client_key_signs_in_with_a_pushed_request_and_a_dpop_proof() {
    let (idp, stacks, _) = strict().await;
    stacks.check_support().await.unwrap();
    let begun = stacks.authorization_request().await.unwrap();
    // The browser learns nothing about the request.
    for private in [&begun.state, &begun.nonce, "scope", "code_challenge"] {
        assert!(!begun.url.contains(private), "{}", begun.url);
    }
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    assert_eq!(back.state, begun.state);
    let subject = exchange(&stacks, &begun, &back.code, Some(&back.iss)).await;
    assert_eq!(subject.unwrap(), "ada");
    // Without a demand for a nonce, one request is enough.
    assert_eq!(idp.requests("/token").await.len(), 1);
}

#[tokio::test]
async fn a_demanded_dpop_nonce_is_answered_once() {
    let (idp, stacks, _) = strict().await;
    idp.demand_nonce(false);
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    // The provider also refuses a reused assertion, so the second request
    // carries a new one.
    exchange(&stacks, &begun, &back.code, Some(&back.iss))
        .await
        .unwrap();
    assert_eq!(idp.requests("/token").await.len(), 2);

    // A provider that is never satisfied is not asked a third time.
    let (idp, stacks, _) = strict().await;
    idp.demand_nonce(true);
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    let refused = exchange(&stacks, &begun, &back.code, Some(&back.iss)).await;
    assert!(
        matches!(refused, Err(AuthError::LoginRejected(_))),
        "{refused:?}"
    );
    assert_eq!(idp.requests("/token").await.len(), 2);
}

#[tokio::test]
async fn the_callback_must_name_this_issuer() {
    let (idp, stacks, _) = strict().await;
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    let with_slash = format!("{}/", back.iss);
    for iss in [None, Some("https://elsewhere.example"), Some(&*with_slash)] {
        let refused = exchange(&stacks, &begun, &back.code, iss).await;
        assert!(
            matches!(refused, Err(AuthError::LoginRejected(_))),
            "{iss:?}: {refused:?}"
        );
    }
    // The code never left for the provider.
    assert!(idp.requests("/token").await.is_empty());
}

#[tokio::test]
async fn a_token_that_is_not_bound_is_refused() {
    let (idp, stacks, _) = strict().await;
    idp.issue_type("Bearer");
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    let refused = exchange(&stacks, &begun, &back.code, Some(&back.iss)).await;
    assert!(
        matches!(&refused, Err(AuthError::LoginRejected(why)) if why.contains("DPoP")),
        "{refused:?}"
    );
}

/// The provider lists RS256 and signs correctly with it, but FAPI 2.0 does
/// not allow it.
#[tokio::test]
async fn an_id_token_signed_with_rs256_is_refused() {
    let (idp, stacks, _) = strict().await;
    idp.sign_with_rs256();
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    let refused = exchange(&stacks, &begun, &back.code, Some(&back.iss)).await;
    assert!(
        matches!(&refused, Err(AuthError::LoginRejected(why)) if why.contains("algorithm `RS256` is not one of")),
        "{refused:?}"
    );
}

/// The provider compares `htu` with its token endpoint less the query.
#[tokio::test]
async fn a_proof_leaves_out_the_query_of_the_token_endpoint() {
    let pem = key_pem();
    let idp = StrictIdp::start_with(&shown(&pem), |metadata| {
        let endpoint = metadata["token_endpoint"].as_str().unwrap();
        metadata["token_endpoint"] = format!("{endpoint}?tenant=a").into();
    })
    .await;
    let stacks = client(config(&idp.issuer(), &pem));
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    exchange(&stacks, &begun, &back.code, Some(&back.iss))
        .await
        .unwrap();
    // The request itself keeps it.
    let sent = idp.requests("/token").await;
    assert_eq!(sent[0].url.query(), Some("tenant=a"));
}

#[tokio::test]
async fn a_refused_pushed_request_is_the_providers_failure() {
    // The provider knows this client by another key.
    let idp = StrictIdp::start(&shown(&key_pem())).await;
    let stacks = client(config(&idp.issuer(), &key_pem()));
    let refused = stacks.authorization_request().await;
    assert!(
        matches!(&refused, Err(AuthError::IdentityProvider(why))
            if why.contains("401") && why.contains("invalid_client")),
        "{refused:?}"
    );

    // An answer that is not an OAuth error still names its status.
    let (idp, stacks, _) = strict().await;
    Mock::given(method("POST"))
        .and(path("/par"))
        .respond_with(ResponseTemplate::new(503).set_body_string("<html>down</html>"))
        .with_priority(1)
        .mount(&idp.server)
        .await;
    let refused = stacks.authorization_request().await;
    assert!(
        matches!(&refused, Err(AuthError::IdentityProvider(why)) if why.contains("503")),
        "{refused:?}"
    );
}

/// Behind a split horizon the requests go to the internal address, and what
/// is signed still names the public one.
#[tokio::test]
async fn an_internal_address_does_not_change_what_is_signed() {
    let public = "https://idp.example";
    let pem = key_pem();
    let idp = StrictIdp::start_with(&shown(&pem), |metadata| {
        let internal = metadata["issuer"].as_str().unwrap().to_owned();
        *metadata = serde_json::from_str(&metadata.to_string().replace(&internal, public)).unwrap();
    })
    .await;
    let stacks = client(OidcConfig {
        internal_issuer: Some(idp.server.uri()),
        ..config(public, &pem)
    });
    // The provider checks `aud` and `htu` against the public address, and is
    // reachable only on the internal one.
    let begun = stacks.authorization_request().await.unwrap();
    assert!(begun.url.starts_with(public), "{}", begun.url);
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    assert_eq!(back.iss, public);
    exchange(&stacks, &begun, &back.code, Some(public))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_provider_without_the_strict_features_is_named_as_such() {
    for member in [
        "token_endpoint_auth_methods_supported",
        "token_endpoint_auth_signing_alg_values_supported",
        "dpop_signing_alg_values_supported",
        "pushed_authorization_request_endpoint",
        "authorization_response_iss_parameter_supported",
    ] {
        let pem = key_pem();
        let idp = StrictIdp::start_with(&shown(&pem), |metadata| {
            metadata.as_object_mut().unwrap().remove(member);
        })
        .await;
        let refused = client(config(&idp.issuer(), &pem)).check_support().await;
        assert!(
            matches!(&refused, Err(AuthError::UnsupportedProvider(why)) if why.contains(member)),
            "{member}: {refused:?}"
        );
    }

    // Id_tokens are signed only with what the profile forbids.
    let pem = key_pem();
    let idp = StrictIdp::start_with(&shown(&pem), |metadata| {
        metadata["id_token_signing_alg_values_supported"] = json!(["RS256"]);
    })
    .await;
    let refused = client(config(&idp.issuer(), &pem)).check_support().await;
    assert!(
        matches!(&refused, Err(AuthError::UnsupportedProvider(why))
            if why.contains("id_token_signing_alg_values_supported")),
        "{refused:?}"
    );

    // Algorithms are listed, but not the key's.
    let pem = key_pem();
    let idp = StrictIdp::start_with(&shown(&pem), |metadata| {
        metadata["token_endpoint_auth_signing_alg_values_supported"] = json!(["PS256", "ES256"]);
        metadata["dpop_signing_alg_values_supported"] = json!(["ES256"]);
    })
    .await;
    let stacks = client(config(&idp.issuer(), &pem));
    let refused = stacks.check_support().await;
    assert!(
        matches!(&refused, Err(AuthError::UnsupportedProvider(why)) if why.contains("EdDSA")),
        "{refused:?}"
    );
    // With a secret none of it is needed, and nobody is asked.
    let mut secret = config("http://127.0.0.1:9", &pem);
    secret.credential = ClientCredential::Secret(CLIENT_SECRET.into());
    let stacks = client(secret);
    stacks.check_support().await.unwrap();
    assert_eq!(stacks.public_jwk(), None);
}

/// Post a form to the provider; returns the status and the `error`.
async fn post(url: String, dpop: &[String], form: &[(&str, String)]) -> (u16, String) {
    let mut request = reqwest::Client::new().post(url).form(form);
    for proof in dpop {
        request = request.header("DPoP", proof);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    let error = body["error"].as_str().unwrap_or_default().to_owned();
    (status, error)
}

fn assertion_claims(issuer: &str) -> Value {
    let now = Utc::now().timestamp();
    json!({
        "iss": CLIENT_ID, "sub": CLIENT_ID, "aud": issuer,
        "jti": uuid::Uuid::now_v7().to_string(), "iat": now, "exp": now + 60,
    })
}

fn with(mut value: Value, member: &str, to: Value) -> Value {
    value[member] = to;
    value
}

/// What makes the provider strict: each request here differs from one it
/// accepts in a single way.
#[tokio::test]
async fn the_strict_provider_refuses_a_secret_a_wrong_audience_and_a_reused_jti() {
    let (idp, _, pem) = strict().await;
    let issuer = idp.issuer();
    let par = format!("{issuer}/par");
    let push = |assertion: String| {
        let par = par.clone();
        async move {
            let form = [
                ("client_id", CLIENT_ID.to_owned()),
                ("client_assertion_type", ASSERTION_TYPE.to_owned()),
                ("client_assertion", assertion),
            ];
            post(par, &[], &form).await
        }
    };
    let refused = (401, "invalid_client".to_owned());
    let header = json!({ "alg": "EdDSA" });
    let good = sign(&pem, &header, &assertion_claims(&issuer));
    assert_eq!(push(good.clone()).await.0, 201);
    assert_eq!(push(good).await, refused, "a reused jti");

    let token = json!(format!("{issuer}/token"));
    for aud in [
        json!("https://elsewhere.example"),
        token,
        json!([issuer.clone()]),
    ] {
        let claims = with(assertion_claims(&issuer), "aud", aud.clone());
        let assertion = sign(&pem, &header, &claims);
        assert_eq!(push(assertion).await, refused, "{aud}");
    }
    let expired = with(assertion_claims(&issuer), "exp", json!(1));
    assert_eq!(push(sign(&pem, &header, &expired)).await, refused);
    let foreign = sign(&key_pem(), &header, &assertion_claims(&issuer));
    assert_eq!(push(foreign).await, refused, "another key");

    let secret = [
        ("client_id", CLIENT_ID.to_owned()),
        ("client_secret", CLIENT_SECRET.to_owned()),
    ];
    assert_eq!(post(par.clone(), &[], &secret).await, refused);
    assert_eq!(post(format!("{issuer}/token"), &[], &secret).await, refused);
}

#[tokio::test]
async fn the_strict_provider_refuses_a_request_that_was_not_pushed() {
    let (idp, _, pem) = strict().await;
    // Stacks with a secret puts the request in the browser's address.
    let mut secret = config(&idp.issuer(), &pem);
    secret.credential = ClientCredential::Secret(CLIENT_SECRET.into());
    let begun = client(secret).authorization_request().await.unwrap();
    let refused = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap_err();
    assert!(refused.contains("not pushed"), "{refused}");
}

#[tokio::test]
async fn the_strict_provider_refuses_a_missing_or_wrong_dpop_proof() {
    let (idp, stacks, pem) = strict().await;
    let issuer = idp.issuer();
    let token = format!("{issuer}/token");
    let begun = stacks.authorization_request().await.unwrap();
    let back = idp
        .authorize(&begun.url, NextLogin::subject("ada"))
        .unwrap();
    let redeem = |proofs: Vec<String>| {
        let form = [
            ("grant_type", "authorization_code".to_owned()),
            ("code", back.code.clone()),
            ("code_verifier", begun.pkce_verifier.clone()),
            ("redirect_uri", REDIRECT_URI.to_owned()),
            ("client_assertion_type", ASSERTION_TYPE.to_owned()),
            (
                "client_assertion",
                sign(&pem, &json!({ "alg": "EdDSA" }), &assertion_claims(&issuer)),
            ),
        ];
        let token = token.clone();
        async move { post(token, &proofs, &form).await }
    };
    let mine = key_pem();
    let header = json!({ "typ": "dpop+jwt", "alg": "EdDSA", "jwk": public_jwk(&mine) });
    let claims = || {
        json!({
            "jti": uuid::Uuid::now_v7().to_string(), "htm": "POST", "htu": token,
            "iat": Utc::now().timestamp(),
        })
    };
    let refused = (400, "invalid_dpop_proof".to_owned());
    let wrong = [
        ("none", vec![]),
        (
            "two",
            vec![
                sign(&mine, &header, &claims()),
                sign(&mine, &header, &claims()),
            ],
        ),
        (
            "another method",
            vec![sign(&mine, &header, &with(claims(), "htm", json!("GET")))],
        ),
        (
            "another address",
            vec![sign(
                &mine,
                &header,
                &with(claims(), "htu", json!(format!("{issuer}/par"))),
            )],
        ),
        (
            "an old one",
            vec![sign(&mine, &header, &with(claims(), "iat", json!(1)))],
        ),
        (
            "another type",
            vec![sign(
                &mine,
                &with(header.clone(), "typ", json!("JWT")),
                &claims(),
            )],
        ),
        (
            "signed with another key",
            vec![sign(&key_pem(), &header, &claims())],
        ),
    ];
    for (what, proofs) in wrong {
        assert_eq!(redeem(proofs).await, refused, "{what}");
    }
    // None of them used the code up, and a correct proof redeems it.
    let good = sign(&mine, &header, &claims());
    assert_eq!(redeem(vec![good.clone()]).await.0, 200);
    assert_eq!(redeem(vec![good]).await, refused, "a reused proof");
}

#[tokio::test]
async fn the_api_signs_in_against_a_strict_provider() {
    let pem = key_pem();
    let idp = StrictIdp::start(&shown(&pem)).await;
    let Some(env) = Env::with_oidc(config(&idp.issuer(), &pem)).await else {
        return;
    };
    let client = env.client();
    // Without the issuer the sign-in is refused; with it, it completes.
    for (named, status) in [
        (false, StatusCode::BAD_REQUEST),
        (true, StatusCode::CREATED),
    ] {
        let started: OidcAuthorization = client
            .post("/api/v1/auth/oidc/authorizations")
            .send()
            .await
            .assert_status(StatusCode::OK)
            .json();
        let back = idp
            .authorize(&started.authorization_url, NextLogin::subject("ada"))
            .unwrap();
        let mut body = json!({ "code": back.code, "state": back.state });
        if named {
            body["iss"] = back.iss.into();
        }
        let response = client
            .post("/api/v1/sessions")
            .json(&body)
            .cookie(LOGIN_COOKIE, &back.state)
            .send()
            .await;
        response.assert_status(status);
        if named {
            let session: CurrentSession = response.json();
            assert_eq!(session.user.display_name, "ada");
        } else {
            response.assert_problem_type(&support::problem("sign-in-failed"));
        }
    }

    // A provider that turns out not to be strict is the provider's failure,
    // and so is one that refuses Stacks' own request, here because another
    // key is registered.
    let stranger = StrictIdp::start(&shown(&key_pem())).await;
    let lax = StrictIdp::start_with(&shown(&pem), |metadata| {
        metadata["dpop_signing_alg_values_supported"] = json!([]);
    })
    .await;
    client.assert_conformance();
    for idp in [lax, stranger] {
        let client = env.client_with_issuer(&idp.issuer());
        client
            .post("/api/v1/auth/oidc/authorizations")
            .send()
            .await
            .assert_status(StatusCode::BAD_GATEWAY)
            .assert_problem_type(&support::problem("identity-provider-unavailable"));
        client.assert_conformance();
    }
}
