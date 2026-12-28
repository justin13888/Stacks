//! Every operation's guard, table-driven from the document: whatever
//! operation an area adds, this checks it.
//!
//! - the document knows two credentials, a user's session cookie and a Beam
//!   server's signature. Only the operations below may be called without one,
//!   and each of the others refuses the credential it does not take;
//! - a guarded operation treats a request that carries a bearer token as
//!   signed out, and admits a signed-in caller;
//! - an administrative operation refuses a non-administrator's session.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use kynos::http::{Method, StatusCode};
use serde_json::{Value, json};
use stacks_core::entity::enums::Role;
use support::Credentials;
use support::example::Examples;

/// The operations open to anyone: signing in, the reference, this server's
/// public link key, and the probes.
const OPEN: [&str; 7] = [
    "createOidcAuthorization",
    "createSession",
    "docs_api_docs",
    "docs_api_openapi_json",
    "getLinkKey",
    "getLiveness",
    "getReadiness",
];

struct Guarded {
    method: Method,
    path: String,
    admin: bool,
    /// Whether a Beam server calls it, and no user.
    signed: bool,
}

/// The guarded operations, and the ids of the others.
fn operations(document: &Value) -> (Vec<Guarded>, Vec<String>) {
    let examples = Examples::new(document);
    let (mut guarded, mut open) = (Vec::new(), Vec::new());
    for (template, item) in document["paths"].as_object().expect("paths") {
        for (method, op) in item.as_object().expect("a path item") {
            let id = op["operationId"].as_str().expect("an operation id");
            let Some(security) = op["security"].as_array().filter(|s| !s.is_empty()) else {
                open.push(id.to_owned());
                continue;
            };
            let signed = *security == [json!({ "PeerSignature": [] })];
            let admin = if *security == [json!({ "SessionCookie": ["admin"] })] {
                true
            } else {
                assert!(
                    signed || *security == [json!({ "SessionCookie": [] })],
                    "{id}"
                );
                false
            };
            let mut path = template.clone();
            for p in op["parameters"].as_array().into_iter().flatten() {
                if p["in"] == "path" {
                    let name = p["name"].as_str().expect("a name");
                    let value = match examples.of(&p["schema"]) {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    path = path.replace(&format!("{{{name}}}"), &value);
                }
            }
            guarded.push(Guarded {
                method: Method::from_bytes(method.to_ascii_uppercase().as_bytes())
                    .expect("a method"),
                path,
                admin,
                signed,
            });
        }
    }
    (guarded, open)
}

#[tokio::test]
async fn every_operation_enforces_its_guard() {
    let mut env = env!();
    env.connect_beam().await;
    let client = env.client();
    let document = serde_json::to_value(&env.document).expect("JSON");
    let schemes = document["components"]["securitySchemes"]
        .as_object()
        .expect("security schemes");
    assert_eq!(
        schemes.keys().collect::<Vec<_>>(),
        ["PeerSignature", "SessionCookie"]
    );

    let (guarded, mut open) = operations(&document);
    open.sort();
    assert_eq!(open, OPEN);
    // The one operation that destroys an account is an administrator's alone.
    assert!(
        guarded.iter().any(|op| op.method == Method::DELETE
            && op.path.starts_with("/api/v1/admin/users/")
            && op.admin),
        "purging an account must need an administrator"
    );

    for op in &guarded {
        let at = format!("{} {}", op.method, op.path);
        assert_eq!(op.admin, op.path.starts_with("/api/v1/admin/"), "{at}");
        // Fresh callers, since signing out spends the session it is sent with.
        let ada = env.user(Role::User).await;
        let root = env.user(Role::Admin).await;
        let request = || client.method(op.method.clone(), &op.path);

        // A bearer token is no credential, not even an administrator's
        // genuine session sent as one.
        let old = format!("stk_{}", "0".repeat(64));
        for token in [&old, &root.session] {
            let response = request().bearer(token).send().await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{at}");
        }

        assert_eq!(
            op.signed,
            op.path.starts_with("/api/v1/peer/"),
            "{at}: a peer operation is signed, and no other is"
        );
        // Signed requests carry no body here: the signature covers that.
        let signed = env.sign(request(), op.method.as_str(), &op.path, b"");
        if op.signed {
            for user in [&ada, &root] {
                let response = request().session(user).send().await;
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{at}");
                response.assert_problem_type(support::peers::SIGNATURE_REFUSED);
            }
            admitted(signed.send().await.status(), &at);
            continue;
        }
        let response = signed.send().await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{at}");

        let response = request().session(&ada).send().await;
        if op.admin {
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{at}");
            response.assert_problem_type(&support::problem("administrator-required"));
        } else {
            admitted(response.status(), &at);
        }
        let response = request().session(&root).send().await;
        admitted(response.status(), &at);
    }
    client.assert_conformance();
}

/// The request got past the guard, whatever became of it: it carries no body
/// or query, so many operations refuse it for that.
fn admitted(status: StatusCode, at: &str) {
    assert!(
        status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
        "{at} refused a caller it admits: {status}"
    );
}
