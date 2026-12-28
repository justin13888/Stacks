//! Who is calling, and what they may do.
//!
//! A user has one credential (docs/adr/0004-auth-sessions.md): the web app's
//! **session**, an opaque token in the httpOnly `stacks_session` cookie,
//! minted by `POST /api/v1/sessions` after an OpenID Connect sign-in. A
//! configured Beam server has another, its **signature** over each request
//! (docs/peer-protocol.md). Neither is read where the other is expected.
//!
//! Each guard is a type, so what an operation demands is both enforced and
//! declared by its first argument:
//!
//! | Guard | Accepts | `security` |
//! | --- | --- | --- |
//! | [`SignedIn`] | a session | `[{SessionCookie: []}]` |
//! | [`Administrator`] | an administrator's session | `[{SessionCookie: [admin]}]` |
//! | [`SignedPeer`] | a configured peer's signature | `[{PeerSignature: []}]` |
//!
//! `admin` rides on the *scheme*, as its default scope, rather than on a
//! `Scoped` guard, so both guards destructure as `Auth(caller)`.
//!
//! A signature covers the body, which a guard does not see. [`SignedPeer`]
//! checks all but the body, and names nobody; who is calling is told only by
//! [`Signed`](crate::peers::Signed), which every peer operation takes its body
//! in, and which checks the rest.

use std::time::Duration;

use kynos::error::rejection::AuthRejection;
use kynos::http::{HeaderMap, Method, Parts, Uri};
use kynos::prelude::*;
use kynos::security::carrier::{ApiKey, Carries};
use kynos::security::{Authenticates, Authenticator, Authorizer, Scope as KynosScope};
use stacks_core::entity::{session, user};
use stacks_core::peers::{CHECK_COOLDOWN, Refusal};
use stacks_link::RequestHead;
use uuid::Uuid;

use crate::app::App;
use crate::peers::Exchange;

/// The cookie the session travels in.
pub const SESSION_COOKIE: &str = "stacks_session";

macro_rules! problem_type {
    ($slug:literal) => {
        concat!(
            "https://github.com/justin13888/Stacks/blob/master/docs/adr/0006-error-model.md#",
            $slug
        )
    };
}

/// The 403 for a credential whose account an administrator deactivated.
pub const ACCOUNT_DEACTIVATED: &str = problem_type!("account-deactivated");
/// The 403 for a non-administrator reaching an administrative operation.
pub const ADMINISTRATOR_REQUIRED: &str = problem_type!("administrator-required");
/// The 403 for a request whose credential could not be checked because the
/// credential store (PostgreSQL) failed.
///
/// A 503 would be the honest status. kynos 0.4 let an authenticator answer
/// only 401 or 403; kynos 0.5 added `AuthRejection::unavailable`
/// (getkono/kynos#993), and moving to it is a change of status clients see,
/// so it is not taken yet. A 401 would tell the
/// web app the session is gone and sign the user out during an outage, so the
/// refusal is a 403 with a type of its own that a client can tell apart and
/// retry.
pub const CREDENTIAL_STORE_UNAVAILABLE: &str = problem_type!("credential-store-unavailable");

/// What a session may hold beyond being signed in, as kynos sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    Admin,
}

impl KynosScope for Grant {
    fn name(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
        }
    }
}

/// A verified caller: the account, and the session that proved it.
#[derive(Clone, Debug)]
pub struct Caller {
    pub user: user::Model,
    pub session: session::Model,
}

impl Caller {
    pub fn id(&self) -> Uuid {
        self.user.id
    }
}

// The one component key is registered by both scheme types below. The
// registry merges them only while their descriptions are identical, and
// reports a conflict otherwise, so the router's validation test catches a
// description edited in one place and not the other.

/// A session, demanding nothing beyond being signed in.
#[derive(SecurityScheme)]
#[security(api_key(in = "cookie", name = "stacks_session"))]
#[security(name = "SessionCookie", credential = Caller, scope = Grant)]
#[security(
    description = "The web app's session: an opaque token in an httpOnly cookie, set by `createSession`."
)]
pub struct Session;

/// A session whose account is an administrator.
#[derive(SecurityScheme)]
#[security(api_key(in = "cookie", name = "stacks_session"))]
#[security(name = "SessionCookie", credential = Caller, scope = Grant, scopes(Grant::Admin))]
#[security(
    description = "The web app's session: an opaque token in an httpOnly cookie, set by `createSession`."
)]
pub struct AdminSession;

/// Reads or changes the caller's own data.
pub type SignedIn = Auth<Session>;
/// Administers the deployment.
pub type Administrator = Auth<AdminSession>;

/// Verifies a session against the database.
pub struct Verifier;

/// Whether an account holds a grant through its role.
fn role_allows(user: &user::Model, grant: Grant) -> bool {
    match grant {
        Grant::Admin => user.is_admin(),
    }
}

/// A genuine credential whose account is deactivated is refused rather than
/// unknown: the 403 tells the client that signing in again will not help.
fn admit(user: &user::Model) -> Result<(), AuthRejection> {
    if user.is_active() {
        Ok(())
    } else {
        Err(AuthRejection::forbidden_as(ACCOUNT_DEACTIVATED))
    }
}

fn store_unavailable(e: sea_orm::DbErr) -> AuthRejection {
    tracing::error!(error = %e, "credential lookup failed");
    AuthRejection::forbidden_as(CREDENTIAL_STORE_UNAVAILABLE)
}

impl Verifier {
    async fn session(presented: &ApiKey, context: &App) -> Result<Caller, AuthRejection> {
        let found = context
            .auth
            .authenticate_session(presented.as_str())
            .await
            .map_err(store_unavailable)?
            .ok_or_else(AuthRejection::unauthenticated)?;
        admit(&found.user)?;
        Ok(Caller {
            user: found.user,
            session: found.session,
        })
    }
}

macro_rules! cookie_scheme {
    ($($scheme:ty),+) => {$(
        impl Authenticator<$scheme, App> for Verifier {
            async fn authenticate(
                &self,
                presented: ApiKey,
                context: &App,
            ) -> Result<Caller, AuthRejection> {
                Self::session(&presented, context).await
            }
        }

        impl Authorizer<$scheme, App, Grant> for Verifier {
            /// `admin` needs an administrator behind the session.
            async fn authorize(
                &self,
                caller: &Caller,
                scopes: &[Grant],
                _context: &App,
            ) -> Result<(), AuthRejection> {
                if scopes.iter().all(|g| role_allows(&caller.user, *g)) {
                    Ok(())
                } else {
                    Err(AuthRejection::forbidden_as(ADMINISTRATOR_REQUIRED))
                }
            }
        }

        impl Authenticates<$scheme> for App {
            type Authenticator = Verifier;

            fn authenticator(&self) -> &Verifier {
                &Verifier
            }
        }
    )+};
}

cookie_scheme!(Session, AdminSession);

// --------------------------------------------------------------------- peers

/// The headers a signature travels with (RFC 9421 and RFC 9530).
#[derive(Debug, HeaderParams)]
pub struct SignatureHeaders {
    /// What the `ed25519` and `ml-dsa-65` signatures cover, and their
    /// parameters.
    #[header(rename = "Signature-Input")]
    pub signature_input: String,
    /// The SHA-256 of the body: `sha-256=:…:`.
    #[header(rename = "Content-Digest")]
    pub content_digest: String,
    /// The key fingerprint of the server the request is for.
    #[header(rename = "Stacks-Link-Receiver")]
    pub stacks_link_receiver: String,
}

/// A request signed by a configured Beam server.
#[derive(SecurityScheme)]
#[security(api_key(in = "header", name = "Signature"))]
#[security(name = "PeerSignature", credential = HeadVerified, challenge = "Signature")]
#[security(unavailable, forbids = false, reads = SignatureHeaders, carrier = manual)]
#[security(
    description = "A Beam server's hybrid Ed25519 and ML-DSA-65 signatures over the request (HTTP Message Signatures, RFC 9421), as docs/peer-protocol.md specifies. Only servers the administrator configured are accepted."
)]
pub struct PeerSignature;

/// A Beam server calls, and everything about its request but the body holds.
pub type SignedPeer = Auth<PeerSignature>;

/// That the head was verified. It names no peer on purpose: a request is
/// somebody's only once [`Signed`](crate::peers::Signed) has read its body.
pub struct HeadVerified(());

/// The head of a request, for the signature over it.
pub struct SignedHead {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    exchange: Exchange,
}

impl Carries for PeerSignature {
    type Presented = SignedHead;

    fn present(parts: &Parts) -> Result<Option<SignedHead>, AuthRejection> {
        // An operation mounted without `Signatures` has nowhere to keep what
        // the body is checked against, and takes no request.
        let exchange = parts
            .extensions
            .get::<Exchange>()
            .cloned()
            .ok_or_else(AuthRejection::unauthenticated)?;
        Ok(Some(SignedHead {
            method: parts.method.clone(),
            uri: parts.uri.clone(),
            headers: parts.headers.clone(),
            exchange,
        }))
    }
}

impl Authenticator<PeerSignature, App> for Verifier {
    async fn authenticate(
        &self,
        presented: SignedHead,
        context: &App,
    ) -> Result<HeadVerified, AuthRejection> {
        let head = RequestHead {
            method: &presented.method,
            uri: &presented.uri,
        };
        let pending = context
            .peers
            .verify_head(&context.db, head, &presented.headers)
            .await
            .map_err(|refusal| refuse(&refusal, &presented.exchange))?;
        presented.exchange.verified(pending);
        Ok(HeadVerified(()))
    }
}

impl Authenticates<PeerSignature> for App {
    type Authenticator = Verifier;

    fn authenticator(&self) -> &Verifier {
        &Verifier
    }
}

/// How long a peer waits before it sends a request again that could not be
/// checked.
const RETRY_PEER_AFTER: Duration = CHECK_COOLDOWN;

/// The response to a refused request: a 503 when it may be fine and could not
/// be checked, or else a 401, for which the reason is left in `exchange`.
pub(crate) fn refuse(refusal: &Refusal, exchange: &Exchange) -> AuthRejection {
    if refusal.is_temporary() {
        AuthRejection::unavailable::<PeerSignature>().with_retry_after(RETRY_PEER_AFTER)
    } else {
        exchange.refused(refusal.to_string());
        AuthRejection::unauthenticated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problem_types_share_the_base() {
        for uri in [
            ACCOUNT_DEACTIVATED,
            ADMINISTRATOR_REQUIRED,
            CREDENTIAL_STORE_UNAVAILABLE,
        ] {
            assert!(uri.starts_with(crate::problem::BASE), "{uri}");
        }
    }
}
