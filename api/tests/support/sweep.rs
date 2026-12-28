//! The statuses every operation shares, driven from the document.
//!
//! For each operation carrying a tag, and for each of these statuses it
//! declares, one request that must produce it:
//!
//! | Status | Request |
//! | --- | --- |
//! | 401 | no credential |
//! | 403 | a deactivated account's session; a cross-site `Sec-Fetch-Site` for an unsafe method |
//! | 406 | `Accept-Encoding` refusing every coding, `identity` included |
//! | 429 | the rate limiter already spent |
//! | 400 | an unparseable path parameter, `limit=0`, malformed JSON, or a missing required query parameter |
//! | 408 | one frame of a body, then nothing, past the server's idle timeout |
//! | 413 | a declared length past the body limit |
//! | 415 | a body in a media type the operation does not read |
//! | 422 | a JSON body that is not the schema's shape |
//! | 503 | a signed request, on the same database, where its nonce cannot be kept |
//! | 500 | a database that refuses everything but authenticating a session |
//!
//! An operation Beam servers call has no session: its requests are signed by
//! [`Env::beam`], over the very bytes that are to be refused.
//!
//! Each request is otherwise valid, built from the document's own schemas
//! by [`Examples`], so the status is the one being exercised and not an
//! earlier refusal. The domain statuses (2xx, 404, 409, upstream 502/503)
//! are each area's own tests.

use futures::StreamExt;
use kynos::http::{Method as HttpMethod, StatusCode};
use kynos::test::{TestClient, TestRequest};
use serde_json::Value;
use stacks_core::entity::enums::Role;

use super::example::Examples;
use super::{Credentials, Env, TestUser};
use api::app::App;

/// An operation as the sweep reads it.
struct Operation {
    method: String,
    template: String,
    responses: Vec<String>,
    path_params: Vec<(String, Value)>,
    required_query: Vec<(String, Value)>,
    has_limit: bool,
    json_body: Option<Value>,
    /// Whether the operation reads the sign-in cookie, which must carry the
    /// body's `state`.
    reads_login: bool,
    multipart: bool,
    session: bool,
    admin: bool,
    /// Whether a Beam server calls it, and signs the request.
    signed: bool,
}

impl Operation {
    fn http_method(&self) -> HttpMethod {
        HttpMethod::from_bytes(self.method.to_ascii_uppercase().as_bytes()).expect("a method")
    }

    fn unsafe_method(&self) -> bool {
        !matches!(self.method.as_str(), "get" | "head" | "options")
    }

    fn path(&self, invalid: bool) -> String {
        let mut path = self.template.clone();
        for (name, schema) in &self.path_params {
            let value = if invalid {
                "!invalid".to_owned()
            } else {
                match schema {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                }
            };
            path = path.replace(&format!("{{{name}}}"), &value);
        }
        path
    }

    fn query(&self, extra: &[(&str, &str)], omit_required: bool) -> String {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if !omit_required {
            for (name, value) in &self.required_query {
                let v = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                pairs.push((name.clone(), v));
            }
        }
        for (k, v) in extra {
            pairs.push(((*k).to_owned(), (*v).to_owned()));
        }
        if pairs.is_empty() {
            return String::new();
        }
        let encoded: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        format!("?{encoded}")
    }
}

fn operations(env: &Env, tag: &str) -> (Vec<Operation>, Value) {
    let document = serde_json::to_value(env.area(tag)).expect("the document as JSON");
    let full = serde_json::to_value(&env.document).expect("the document as JSON");
    let examples = Examples::new(&full);
    let mut out = Vec::new();
    let paths = document["paths"].as_object().expect("paths").clone();
    for (template, item) in paths {
        for (method, op) in item.as_object().expect("a path item") {
            if !matches!(method.as_str(), "get" | "put" | "post" | "delete" | "patch") {
                continue;
            }
            let params = op["parameters"].as_array().cloned().unwrap_or_default();
            let mut path_params = Vec::new();
            let mut required_query = Vec::new();
            let mut has_limit = false;
            let mut reads_login = false;
            for p in params {
                let name = p["name"].as_str().expect("a parameter name").to_owned();
                match p["in"].as_str() {
                    Some("cookie") => reads_login |= name == api::sessions::LOGIN_COOKIE,
                    Some("path") => path_params.push((name, examples.of(&p["schema"]))),
                    Some("query") => {
                        has_limit |= name == "limit";
                        if p["required"] == Value::Bool(true) {
                            required_query.push((name, examples.of(&p["schema"])));
                        }
                    }
                    _ => {}
                }
            }
            let content = &op["requestBody"]["content"];
            let json_body = content
                .get("application/json")
                .map(|c| examples.of(&c["schema"]));
            let multipart = content.get("multipart/form-data").is_some();
            let security = op["security"].as_array().cloned().unwrap_or_default();
            let session = security.iter().any(|r| r.get("SessionCookie").is_some());
            let admin = security.iter().any(|r| {
                r["SessionCookie"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|v| v == "admin"))
            });
            let signed = security.iter().any(|r| r.get("PeerSignature").is_some());
            let responses = op["responses"]
                .as_object()
                .map(|r| r.keys().cloned().collect())
                .unwrap_or_default();
            out.push(Operation {
                method: method.clone(),
                template: template.clone(),
                responses,
                path_params,
                required_query,
                has_limit,
                json_body,
                reads_login,
                multipart,
                session,
                admin,
                signed,
            });
        }
    }
    (out, full)
}

/// The refused accounts a sweep sends requests as. Each operation gets a
/// fresh caller of its own, since some (signing out, revoking) spend the
/// credential they are called with.
struct Cast {
    deactivated: TestUser,
    deactivated_admin: TestUser,
}

impl Cast {
    async fn new(env: &Env) -> Self {
        let deactivated = env.user(Role::User).await;
        env.deactivate(&deactivated).await;
        let deactivated_admin = env.user(Role::Admin).await;
        env.deactivate(&deactivated_admin).await;
        Self {
            deactivated,
            deactivated_admin,
        }
    }

    async fn caller(env: &Env, op: &Operation) -> TestUser {
        env.user(if op.admin { Role::Admin } else { Role::User })
            .await
    }

    fn refused(&self, op: &Operation) -> &TestUser {
        if op.admin {
            &self.deactivated_admin
        } else {
            &self.deactivated
        }
    }
}

/// Who a sweep calls an operation as.
struct Caller<'a> {
    env: &'a Env,
    user: TestUser,
}

/// `request`, whose body is `body`, with the credential `op` takes.
fn as_caller<'c>(
    request: TestRequest<'c, App>,
    op: &Operation,
    who: &Caller<'_>,
    body: &[u8],
) -> TestRequest<'c, App> {
    if op.session {
        request.session(&who.user)
    } else if op.signed {
        let target = format!("{}{}", op.path(false), op.query(&[], false));
        who.env
            .sign(request, op.http_method().as_str(), &target, body)
    } else {
        request
    }
}

/// A request for `op` that passes every extractor, without a credential.
fn anonymous<'c>(client: &'c TestClient<App>, op: &Operation) -> TestRequest<'c, App> {
    let mut request = client.method(
        op.http_method(),
        &format!("{}{}", op.path(false), op.query(&[], false)),
    );
    if let Some(body) = &op.json_body {
        request = request.body("application/json", body.to_string());
        if op.reads_login
            && let Some(state) = body["state"].as_str()
        {
            request = request.cookie(api::sessions::LOGIN_COOKIE, state);
        }
    }
    request
}

/// A request for `op` that passes every extractor, as `who`.
fn valid<'c>(
    client: &'c TestClient<App>,
    op: &Operation,
    who: &Caller<'_>,
) -> TestRequest<'c, App> {
    let body = op.json_body.as_ref().map(Value::to_string);
    as_caller(
        anonymous(client, op),
        op,
        who,
        body.unwrap_or_default().as_bytes(),
    )
}

/// Asserts that `op` is refused by `limited`, a client allowed one request a
/// minute.
///
/// The limiter's sliding window weighs the previous minute's count by the
/// share of it still in view, rounded down, so one request spent in the
/// previous minute weighs nothing once a minute boundary passes. The allowance
/// is therefore spent immediately before the request rather than once per
/// sweep, and spent again if a boundary passed between the two: a refused
/// request consumes nothing, and a second boundary cannot pass within one
/// minute.
async fn assert_limited(limited: &TestClient<App>, op: &Operation, who: &Caller<'_>) {
    for _ in 0..2 {
        // The operations Beam servers call have an allowance of their own.
        let spend = if op.template.starts_with("/api/v1/peer/") {
            "/api/v1/peer/key"
        } else {
            "/api/v1/me"
        };
        limited.get(spend).send().await;
        if valid(limited, op, who).send().await.status() == StatusCode::TOO_MANY_REQUESTS {
            return;
        }
    }
    panic!(
        "{} {} was not refused by a spent rate limit",
        op.method, op.template
    );
}

/// Drive every shared status the operations tagged `tag` declare, and
/// check every response the sweep saw against the description.
pub async fn sweep(env: &Env, tag: &str) {
    let (ops, _) = operations(env, tag);
    let cast = Cast::new(env).await;
    let client = env.client();
    let limited = env.limited_client();
    let stalling = env.stalling_client();
    let degraded = env.degraded_client().await;

    for op in &ops {
        let declares = |status: &str| op.responses.iter().any(|s| s == status);
        let caller = Caller {
            env,
            user: Cast::caller(env, op).await,
        };
        let who = &caller;

        if declares("401") {
            anonymous(&client, op)
                .send()
                .await
                .assert_status(StatusCode::UNAUTHORIZED);
        }
        // A signed request is refused before its link can be.
        if declares("403") && !op.signed {
            let response = if op.session {
                anonymous(&client, op)
                    .session(cast.refused(op))
                    .send()
                    .await
            } else {
                anonymous(&client, op)
                    .header("sec-fetch-site", "cross-site")
                    .send()
                    .await
            };
            response.assert_status(StatusCode::FORBIDDEN);
        }
        if declares("406") {
            valid(&client, op, who)
                .header("accept-encoding", "identity;q=0, *;q=0")
                .send()
                .await
                .assert_status(StatusCode::NOT_ACCEPTABLE);
        }
        if declares("429") {
            assert_limited(&limited, op, who).await;
        }
        if declares("400") {
            let request = if !op.path_params.is_empty() {
                let mut r = client.method(
                    op.http_method(),
                    &format!("{}{}", op.path(true), op.query(&[], false)),
                );
                if op.session {
                    r = r.session(&who.user);
                }
                if let Some(body) = &op.json_body {
                    r = r.json(body);
                }
                Some(r)
            } else if op.has_limit {
                let target = format!("{}{}", op.path(false), op.query(&[("limit", "0")], false));
                let mut r = client.method(op.http_method(), &target);
                if op.session {
                    r = r.session(&who.user);
                } else if op.signed {
                    r = env.sign(r, op.http_method().as_str(), &target, b"");
                }
                Some(r)
            } else if op.json_body.is_some() {
                let mut r = client
                    .method(
                        op.http_method(),
                        &format!("{}{}", op.path(false), op.query(&[], false)),
                    )
                    .body("application/json", "{");
                r = as_caller(r, op, who, b"{");
                Some(r)
            } else if !op.required_query.is_empty() {
                let target = format!("{}{}", op.path(false), op.query(&[], true));
                let mut r = client.method(op.http_method(), &target);
                if op.session {
                    r = r.session(&who.user);
                } else if op.signed {
                    r = env.sign(r, op.http_method().as_str(), &target, b"");
                }
                Some(r)
            } else {
                None
            };
            if let Some(request) = request {
                request.send().await.assert_status(StatusCode::BAD_REQUEST);
            }
        }
        if declares("408") {
            let target = format!("{}{}", op.path(false), op.query(&[], false));
            let media_type = if op.multipart {
                "multipart/form-data; boundary=stall"
            } else {
                "application/json"
            };
            let stalled = futures::stream::once(async { bytes::Bytes::from_static(b"{") })
                .chain(futures::stream::pending());
            as_caller(
                stalling
                    .method(op.http_method(), &target)
                    .body_stream(media_type, stalled),
                op,
                who,
                b"{",
            )
            .send()
            .await
            .assert_status(StatusCode::REQUEST_TIMEOUT);
        }
        if op.json_body.is_some() {
            let target = format!("{}{}", op.path(false), op.query(&[], false));
            let with = |r, body| as_caller(r, op, who, body);
            if declares("413") {
                with(
                    client
                        .method(op.http_method(), &target)
                        .body("application/json", "{}"),
                    b"{}",
                )
                .content_length(3 * 1024 * 1024)
                .send()
                .await
                .assert_status(StatusCode::PAYLOAD_TOO_LARGE);
            }
            if declares("415") {
                with(
                    client
                        .method(op.http_method(), &target)
                        .body("text/plain", "x"),
                    b"x",
                )
                .send()
                .await
                .assert_status(StatusCode::UNSUPPORTED_MEDIA_TYPE);
            }
            if declares("422") {
                with(
                    client
                        .method(op.http_method(), &target)
                        .body("application/json", "[]"),
                    b"[]",
                )
                .send()
                .await
                .assert_status(StatusCode::UNPROCESSABLE_ENTITY);
            }
        }
        if declares("500") && !op.multipart {
            // Not asserted here: the generic request may be answered before
            // it needs the database. `assert_covered` misses a 500 that no
            // request reached.
            valid(&degraded, op, who).send().await;
        }
        if op.signed && declares("503") {
            // A nonce that cannot be written down is a request that may be
            // replayed, so none is accepted.
            valid(&degraded, op, who)
                .send()
                .await
                .assert_status(StatusCode::SERVICE_UNAVAILABLE);
        }
        // Last, since it may spend the caller's credential: whatever a valid
        // request yields (often a 404 for an invented id) counts too.
        valid(&client, op, who).send().await;
    }
    client.assert_conformance();
    limited.assert_conformance();
    degraded.assert_conformance();
}
