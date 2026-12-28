//! What Beam servers call: this server's public key, and the operations of
//! docs/peer-protocol.md, each signed by a server the administrator named.
//!
//! A peer operation takes [`SignedPeer`] as its guard and its body in
//! [`Signed`], and is mounted in [`group`], whose [`Signatures`] carries what
//! the guard verified to the extractor:
//!
//! 1. the guard checks the signatures over the head, so a stranger is refused
//!    before its body is read;
//! 2. the extractor reads the body, up to [`MAX_BODY`], holds it to the signed
//!    digest and spends the nonce. Only then is there a peer to act for.
//!
//! An operation without a body takes [`SignedBy`] in its place.
//!
//! The types of the bodies are `stacks_link::wire`'s.

use std::sync::{Arc, Mutex, PoisonError};

use kynos::error::rejection::{AuthRejection, BodyRejection};
use kynos::extract::FromRequest;
use kynos::extract::body::limit::{Capped, collect_capped, declared_length};
use kynos::extract::describe::{Describe, RequestContent};
use kynos::http::body::Body;
use kynos::http::{Parts, Request, Response, StatusCode};
use kynos::middleware::catch_panic::Propagate;
use kynos::middleware::stack::Cons;
use kynos::middleware::{Continued, Interceptor, Next};
use kynos::prelude::*;
use kynos::response::{IntoResponse, Responses};
use kynos::router::operation::OperationCx;
use kynos::schema::registry::Registry;
use kynos::security::SecurityScheme as _;
use sea_orm::DatabaseConnection;
use stacks_core::links::pairing::ConfirmError;
use stacks_core::links::{LinkRefusal, Links};
use stacks_core::peers::Peers;
use stacks_link::wire::{ConfirmPairing, EndLink, problems};
use stacks_link::{PendingRequest, PublicKeyDocument};

use crate::app::App;
use crate::problem::Internal;
use crate::security::{PeerSignature, SignedPeer, refuse};

/// The largest body a peer operation reads: a batch of 100 events needs well
/// under half of it.
pub const MAX_BODY: u64 = 256 * 1024;

/// What Beam servers call.
#[derive(Tag)]
#[tag(
    name = "peers",
    description = "What the Beam servers the administrator connected call, signed with their link keys (docs/peer-protocol.md)."
)]
pub struct PeerOperations;

// ------------------------------------------------------------ signed requests

/// What the guard and the body extractor of one request tell each other, and
/// [`Signatures`].
#[derive(Clone, Default)]
pub struct Exchange(Arc<Mutex<ExchangeState>>);

#[derive(Default)]
struct ExchangeState {
    pending: Option<PendingRequest>,
    refusal: Option<String>,
}

impl Exchange {
    fn with<T>(&self, f: impl FnOnce(&mut ExchangeState) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Keep a request whose head passed, for its body to be checked.
    pub(crate) fn verified(&self, pending: PendingRequest) {
        self.with(|state| state.pending = Some(pending));
    }

    /// Keep why the request was refused, for the response to say.
    pub(crate) fn refused(&self, why: String) {
        self.with(|state| state.refusal = Some(why));
    }
}

/// The request was not accepted as a configured peer's.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("{reason}")]
#[problem(
    type = "https://github.com/justin13888/Stacks/blob/master/docs/peer-protocol.md#signature-refused",
    status = 401,
    title = "Signature refused"
)]
pub struct SignatureRefused {
    reason: String,
    #[problem(headers)]
    challenge: Challenge,
}

/// The challenge every 401 carries.
#[derive(Debug, HeaderParams)]
pub struct Challenge {
    /// How a request proves who sent it.
    #[header(rename = "WWW-Authenticate")]
    pub www_authenticate: String,
}

/// Opens an [`Exchange`] for each request, and answers one that was refused
/// with the protocol's own problem type, which a guard cannot name.
pub(crate) struct Signatures;

impl Interceptor<App> for Signatures {
    type Reads = ();
    type Adds = ();
    type Short = SignatureRefused;

    async fn intercept(
        &self,
        mut request: Request,
        (): (),
        _context: &App,
        next: Next<'_, App>,
    ) -> Result<Continued<()>, SignatureRefused> {
        let exchange = Exchange::default();
        request.extensions_mut().insert(exchange.clone());
        let answered = next.run(request).await;
        if answered.status() != StatusCode::UNAUTHORIZED {
            return Ok(answered);
        }
        Err(SignatureRefused {
            reason: exchange
                .with(|state| state.refusal.take())
                .unwrap_or_else(|| "the request is not signed".to_owned()),
            challenge: Challenge {
                www_authenticate: PeerSignature::challenge().unwrap_or_default().to_owned(),
            },
        })
    }
}

/// The body of a peer's request, whole, unaltered and received for the first
/// time, with the peer that sent it.
pub struct Signed<B> {
    /// The administrator's name for the Beam server.
    pub peer: String,
    pub body: B,
}

/// Why a signed body was not accepted. The 401 and the 503 are the guard's,
/// which declares them.
pub enum SignedRejection {
    Signature(AuthRejection),
    Body(BodyRejection),
}

impl IntoResponse for SignedRejection {
    fn into_response(self) -> Response {
        match self {
            Self::Signature(rejection) => rejection
                .with_challenge(PeerSignature::challenge())
                .into_response(),
            Self::Body(rejection) => rejection.into_response(),
        }
    }
}

impl Responses for SignedRejection {
    fn responses(registry: &mut Registry) -> kynos::openapi::Responses {
        BodyRejection::responses(registry)
    }
}

/// The peer that sent a request without a body, received for the first time.
pub struct SignedBy {
    /// The administrator's name for the Beam server.
    pub peer: String,
}

/// Why a request without a body was not accepted. Its 401 and 503 are the
/// guard's, which declares them.
pub struct SignedByRejection(AuthRejection);

impl IntoResponse for SignedByRejection {
    fn into_response(self) -> Response {
        SignedRejection::Signature(self.0).into_response()
    }
}

impl Responses for SignedByRejection {
    fn responses(_: &mut Registry) -> kynos::openapi::Responses {
        kynos::openapi::Responses::default()
    }
}

impl Describe for SignedBy {
    fn describe(_: &mut OperationCx<'_>) {}
}

impl FromRequest<App> for SignedBy {
    type Rejection = SignedByRejection;

    async fn from_request(
        parts: &mut Parts,
        body: Body,
        context: &App,
    ) -> Result<Self, SignedByRejection> {
        let refused = || SignedByRejection(AuthRejection::unauthenticated());
        let (exchange, pending) = verified(parts).ok_or_else(refused)?;
        // One frame is enough to know that something came along.
        let Capped::Whole(nothing) = collect_capped(body, 0).await else {
            exchange.refused("the request has a body, and this operation takes none".to_owned());
            return Err(refused());
        };
        let peer = context
            .peers
            .accept(&context.db, pending, &nothing)
            .await
            .map_err(|refusal| SignedByRejection(refuse(&refusal, &exchange)))?;
        Ok(Self {
            peer: peer.name().to_owned(),
        })
    }
}

/// The request whose head the guard verified. Without the guard there is
/// none, and nothing says whose request it is.
fn verified(parts: &Parts) -> Option<(Exchange, PendingRequest)> {
    let exchange = parts.extensions.get::<Exchange>()?.clone();
    let pending = exchange.with(|state| state.pending.take())?;
    Some((exchange, pending))
}

impl<B: RequestContent> Describe for Signed<B> {
    fn describe(operation: &mut OperationCx<'_>) {
        B::describe(operation);
    }
}

impl<B: FromRequest<App, Rejection = BodyRejection>> FromRequest<App> for Signed<B> {
    type Rejection = SignedRejection;

    async fn from_request(
        parts: &mut Parts,
        body: Body,
        context: &App,
    ) -> Result<Self, SignedRejection> {
        let Some((exchange, pending)) = verified(parts) else {
            return Err(SignedRejection::Signature(AuthRejection::unauthenticated()));
        };
        let too_large = || SignedRejection::Body(BodyRejection::TooLarge { limit: MAX_BODY });
        if declared_length(&parts.headers).is_some_and(|length| length > MAX_BODY) {
            return Err(too_large());
        }
        let bytes = match collect_capped(body, MAX_BODY).await {
            Capped::Whole(bytes) => bytes,
            cut_short => {
                // The body's own extractor says how the transfer failed.
                let body = cut_short.into_body().ok_or_else(too_large)?;
                return match B::from_request(parts, body, context).await {
                    Err(rejection) => Err(SignedRejection::Body(rejection)),
                    Ok(_) => Err(SignedRejection::Signature(AuthRejection::unauthenticated())),
                };
            }
        };
        let peer = context
            .peers
            .accept(&context.db, pending, &bytes)
            .await
            .map_err(|refusal| SignedRejection::Signature(refuse(&refusal, &exchange)))?
            .name()
            .to_owned();
        let body = B::from_request(parts, Body::from_bytes(bytes), context)
            .await
            .map_err(SignedRejection::Body)?;
        Ok(Self { peer, body })
    }
}

// ----------------------------------------------------------------- operations

/// Why there is no key to read.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum LinkKeyError {
    /// The administrator gave this server no link key.
    #[error("this server has no link key")]
    #[problem(status = 404, title = "Link not configured")]
    LinkNotConfigured,
}

/// Read this server's public link key.
///
/// Anyone may read it. It proves nothing until its fingerprint is the one an
/// administrator was given.
#[kynos::get("/peer/key", operation_id = "getLinkKey")]
async fn get_link_key(
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<Json<PublicKeyDocument>, LinkKeyError> {
    let key = peers.public_key().ok_or(LinkKeyError::LinkNotConfigured)?;
    Ok(Json(key.document()))
}

/// End a link between two accounts, because the Beam server ended its side.
///
/// Succeeds for a link that was already ended or never existed, or that is
/// another server's, which stays as it is.
#[kynos::post("/peer/links/end", operation_id = "endPeerLink")]
async fn end_peer_link(
    Auth(_head): SignedPeer,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Signed {
        peer,
        body: Json(ended),
    }: Signed<Json<EndLink>>,
) -> Result<NoContent, Internal> {
    Links::new(db, peers).end_by_peer(&peer, ended.link).await?;
    Ok(NoContent)
}

/// Why a Beam server may not use a link. The types are the protocol's.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = problems::BASE)]
pub enum LinkRefused {
    /// The link was ended, never existed or belongs to another server. The
    /// caller ends its own side.
    #[error("the link was ended")]
    #[problem(status = 410, title = "Link ended")]
    LinkEnded,
    /// The link's account is deactivated. The caller tries again later.
    #[error("the link's account is disabled")]
    #[problem(status = 403, title = "Link suspended")]
    LinkSuspended,
}

/// What completing a pairing can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = problems::BASE)]
pub enum ConfirmPairingError {
    /// The confirmation is unknown, expired or used.
    #[error("the confirmation is unknown, expired or used")]
    #[problem(status = 404, title = "Pairing refused")]
    PairingRefused,
    #[error(transparent)]
    #[problem(transparent)]
    Link(#[from] LinkRefused),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<ConfirmError> for ConfirmPairingError {
    fn from(e: ConfirmError) -> Self {
        match e {
            ConfirmError::Refused => Self::PairingRefused,
            ConfirmError::Link(LinkRefusal::Ended) => LinkRefused::LinkEnded.into(),
            ConfirmError::Link(LinkRefusal::Suspended) => LinkRefused::LinkSuspended.into(),
            ConfirmError::Link(LinkRefusal::Db(e)) | ConfirmError::Db(e) => Internal::log(e).into(),
        }
    }
}

/// Complete a pairing, because the browser session that began it came back to
/// the Beam server with this confirmation.
///
/// The link starts now. Repeating the call succeeds while the link stands and
/// the confirmation has not expired.
#[kynos::post("/peer/pairings/confirm", operation_id = "confirmPeerPairing")]
async fn confirm_peer_pairing(
    Auth(_head): SignedPeer,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Signed {
        peer,
        body: Json(pairing),
    }: Signed<Json<ConfirmPairing>>,
) -> Result<NoContent, ConfirmPairingError> {
    Links::new(db, peers)
        .confirm(&peer, pairing.link, &pairing.confirmation)
        .await?;
    Ok(NoContent)
}

/// The public key, which is asked for unsigned.
pub(crate) fn key_group() -> Group<App> {
    Group::new("/")
        .tag::<PeerOperations>()
        .mount(kynos::routes![get_link_key])
}

/// The signed operations.
pub(crate) fn group() -> Group<App, Propagate, Cons<Signatures, ()>> {
    Group::new("/")
        .tag::<PeerOperations>()
        .intercept(Signatures)
        .mount(kynos::routes![confirm_peer_pairing, end_peer_link])
}
