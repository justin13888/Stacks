//! Linking the caller's account to accounts on the Beam servers the
//! administrator connected, ending those links, and saying what the titles
//! are that came over one and matched nothing exactly.
//!
//! What the Beam servers themselves call is in [`peers`](crate::peers).

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::entity::beam_link;
use stacks_core::entity::enums::{HeldReason, LinkState};
use stacks_core::links::pairing::PairingError;
use stacks_core::links::{EndError, Links};
use stacks_core::media::{MediaError, MediaService, MetadataProvider};
use stacks_core::peers::Peers;
use stacks_core::streaming::{self, ChoiceError, Receiver};
use stacks_link::Token;
use uuid::Uuid;

use crate::app::App;
use crate::ids::TitleRef;
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::{Internal, TitleNotFound};
use crate::security::SignedIn;

/// The caller's links with Beam servers.
#[derive(Tag)]
#[tag(
    name = "connections",
    description = "The caller's links with accounts on the Beam servers the administrator connected, and what came over them that matches no title exactly."
)]
pub struct Connections;

/// Whether a link is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Active,
    /// The administrator no longer names the Beam server, so nothing is
    /// exchanged with it.
    ServerRemoved,
    /// Ended, from either side. What was exchanged before stays.
    Ended,
}

/// A link between the caller's account and one on a Beam server.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct Connection {
    pub id: Uuid,
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The name of the account there, when it was linked.
    pub beam_account: String,
    pub state: ConnectionState,
    pub connected_at: jiff::Timestamp,
    /// When the link ended; `null` while it has not.
    pub ended_at: Option<jiff::Timestamp>,
}

impl Connection {
    fn new(link: beam_link::Model, peers: &Peers) -> Self {
        let state = match link.state {
            LinkState::Ended => ConnectionState::Ended,
            LinkState::Active if peers.named(&link.peer).is_none() => {
                ConnectionState::ServerRemoved
            }
            LinkState::Active => ConnectionState::Active,
        };
        Self {
            id: link.id,
            server: link.peer,
            beam_account: link.beam_account_name,
            state,
            connected_at: crate::temporal::timestamp(link.created_at),
            ended_at: link.ended_at.map(crate::temporal::timestamp),
        }
    }
}

/// What `/connections/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ConnectionPath {
    pub id: Uuid,
}

/// What a Beam server sent the browser here with.
#[derive(Debug, Schema, Serialize, Deserialize)]
pub struct PairingCode {
    /// The fingerprint of the Beam server's key.
    pub server: String,
    /// The single-use code, a secret.
    pub code: Token,
}

/// A pairing the caller may approve.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct PairingOffer {
    /// The administrator's name for the Beam server.
    pub server: String,
    /// The name of the account there that asked to be linked.
    pub beam_account: String,
    /// Where to send the browser when the caller cancels.
    pub cancel_url: String,
}

/// An approved pairing. There is no link before the browser has been back at
/// the Beam server.
#[derive(Clone, PartialEq, Schema, Serialize, Deserialize)]
pub struct ApprovedPairing {
    /// Where to send the browser now. It holds a single-use secret.
    pub continue_url: String,
}

/// Why a title matched nothing exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnmatchedReason {
    /// No title fits.
    NoMatch,
    /// More than one title fits, such as a remake with the same name.
    SeveralMatches,
    /// The title is known, and numbers or counts its episodes in another way.
    Numbering,
    /// The episode has no air date to tell its season by.
    NoAirDate,
}

impl From<HeldReason> for UnmatchedReason {
    fn from(reason: HeldReason) -> Self {
        match reason {
            // What waits for a provider is never listed.
            HeldReason::NoMatch | HeldReason::Waiting => Self::NoMatch,
            HeldReason::SeveralMatches => Self::SeveralMatches,
            HeldReason::Numbering => Self::Numbering,
            HeldReason::NoAirDate => Self::NoAirDate,
        }
    }
}

/// The ids a Beam server knows a title by.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct BeamTitleIds {
    pub tmdb: Option<i32>,
    pub anilist: Option<i32>,
    pub imdb: Option<String>,
    pub tvdb: Option<u64>,
}

/// A movie, or episodes of one season of a show, that a Beam server says the
/// caller watched or stopped in and that match no title exactly.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct UnmatchedTitle {
    pub id: Uuid,
    /// The title's name, when one of its ids is known here.
    pub name: Option<String>,
    pub ids: BeamTitleIds,
    /// The season as the Beam server numbers it; `null` for a movie.
    pub season: Option<i32>,
    /// The episodes, in order; empty for a movie.
    pub episodes: Vec<i32>,
    /// The administrator's names for the Beam servers it came from.
    pub servers: Vec<String>,
    pub reason: UnmatchedReason,
    /// When the oldest of it was watched.
    pub since: jiff::Timestamp,
}

impl From<streaming::Unmatched> for UnmatchedTitle {
    fn from(u: streaming::Unmatched) -> Self {
        Self {
            id: u.id,
            name: u.name,
            ids: BeamTitleIds {
                tmdb: u.ids.tmdb,
                anilist: u.ids.anilist,
                imdb: u.ids.imdb,
                tvdb: u.ids.tvdb,
            },
            season: u.season,
            episodes: u.episodes,
            servers: u.servers,
            reason: u.reason.into(),
            since: crate::temporal::timestamp(u.since),
        }
    }
}

/// What `/connections/unmatched/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct UnmatchedPath {
    pub id: Uuid,
}

/// The title an unmatched one is.
#[derive(Debug, Schema, Serialize, Deserialize)]
pub struct TitleChoice {
    #[serde(rename = "ref")]
    pub reference: TitleRef,
    /// The season the first unmatched episode is in there (default 1). An
    /// AniList title has only season 1. Ignored for a movie.
    #[schema(minimum = 0)]
    pub season: Option<i32>,
    /// The number the first unmatched episode has there (default 1). Ignored
    /// for a movie.
    #[schema(minimum = 0)]
    pub episode: Option<i32>,
}

/// What listing the links, or the unmatched titles, can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ListConnectionsError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What ending a link can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum DeleteConnectionError {
    /// The caller has no link with that id.
    #[error("no connection of yours has that id")]
    #[problem(status = 404, title = "Connection not found")]
    ConnectionNotFound,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What choosing a title for an unmatched one can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum MatchTitleError {
    /// The caller has no unmatched title with that id.
    #[error("nothing unmatched of yours has that id; it may have been matched since")]
    #[problem(status = 404, title = "Unmatched title not found")]
    UnmatchedNotFound,
    #[error(transparent)]
    #[problem(transparent)]
    TitleNotFound(#[from] TitleNotFound),
    /// The chosen title has no such episode.
    #[error("the title has no such episode")]
    #[problem(status = 404, title = "Episode not found")]
    EpisodeNotFound,
    /// A movie was chosen for a show, or a show for a movie.
    #[error("a movie cannot be matched to a show, nor a show to a movie")]
    #[problem(status = 422, title = "Wrong title kind")]
    WrongTitleKind,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<ChoiceError> for MatchTitleError {
    fn from(e: ChoiceError) -> Self {
        match e {
            ChoiceError::NotFound => Self::UnmatchedNotFound,
            ChoiceError::WrongKind => Self::WrongTitleKind,
            ChoiceError::NoSuchEpisode => Self::EpisodeNotFound,
            ChoiceError::Receive(e) => Internal::log(e).into(),
        }
    }
}

/// What dismissing an unmatched title can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum DismissUnmatchedError {
    /// The caller has no unmatched title with that id.
    #[error("nothing unmatched of yours has that id; it may have been matched since")]
    #[problem(status = 404, title = "Unmatched title not found")]
    UnmatchedNotFound,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What a pairing can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum PairingFailure {
    /// No Beam server with that key is configured.
    #[error("this server is not connected to that Beam server; its administrator can do that")]
    #[problem(status = 404, title = "Beam server not found")]
    BeamServerNotFound,
    /// The code is unknown, expired or used. Which of them is not said.
    #[error("the request to connect has expired or was used already; start again in Beam")]
    #[problem(status = 404, title = "Pairing refused")]
    PairingRefused,
    /// The caller has a link with that Beam server.
    #[error("your account is connected to that Beam server already; disconnect it first")]
    #[problem(status = 409, title = "Already connected")]
    AlreadyConnected,
    /// The Beam server could not be reached, or answered unusably.
    #[error("the Beam server did not answer as expected; try again in a moment")]
    #[problem(status = 502, title = "Beam server unavailable")]
    BeamServerUnavailable,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<PairingError> for PairingFailure {
    fn from(e: PairingError) -> Self {
        match e {
            PairingError::UnknownServer => Self::BeamServerNotFound,
            PairingError::Refused => Self::PairingRefused,
            PairingError::AlreadyLinked => Self::AlreadyConnected,
            PairingError::Unavailable(cause) => {
                tracing::warn!(%cause, "a Beam server failed a pairing");
                Self::BeamServerUnavailable
            }
            e @ (PairingError::Token(_) | PairingError::Db(_)) => Internal::log(e).into(),
        }
    }
}

/// List the caller's links with Beam servers, newest first.
///
/// There is one for each server: the active one, or else the one that ended
/// last.
#[kynos::get("/connections", operation_id = "listConnections")]
async fn list_connections(
    Auth(caller): SignedIn,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<Json<Page<Connection>>, ListConnectionsError> {
    let links = Links::new(db, peers.clone())
        .of_user(caller.id())
        .await
        .map_err(Internal::log)?;
    let page = page::by_id_desc(links, |link| link.id, &params)?;
    Ok(Json(page.map(|link| Connection::new(link, &peers))))
}

/// End a link with a Beam server.
///
/// Nothing is exchanged from then on, in either direction, and the Beam server
/// is told as soon as it can be reached. What was exchanged before stays.
/// Ending a link that has ended changes nothing.
#[kynos::delete("/connections/{id}", operation_id = "deleteConnection")]
async fn delete_connection(
    Auth(caller): SignedIn,
    Path(path): Path<ConnectionPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<NoContent, DeleteConnectionError> {
    Links::new(db, peers)
        .end_by_user(caller.id(), path.id)
        .await
        .map_err(|e| match e {
            EndError::NotFound => DeleteConnectionError::ConnectionNotFound,
            EndError::Db(e) => Internal::log(e).into(),
        })?;
    Ok(NoContent)
}

/// Ask a Beam server whose pairing code this is, without spending it.
#[kynos::post("/connections/pairings/lookup", operation_id = "lookUpPairing")]
async fn look_up_pairing(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Json(pairing): Json<PairingCode>,
) -> Result<Json<PairingOffer>, PairingFailure> {
    let offer = Links::new(db, peers)
        .look_up(caller.id(), &pairing.server, pairing.code)
        .await?;
    Ok(Json(PairingOffer {
        server: offer.server,
        beam_account: offer.beam_account,
        cancel_url: offer.cancel_url,
    }))
}

/// Approve linking the caller's account to the Beam account a code is for.
///
/// This spends the code. The link is made once the browser is back at the Beam
/// server, in the session that began there.
#[kynos::post("/connections/pairings/approve", operation_id = "approvePairing")]
async fn approve_pairing(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Json(pairing): Json<PairingCode>,
) -> Result<Json<ApprovedPairing>, PairingFailure> {
    let continue_url = Links::new(db, peers)
        .approve(&caller.user, &pairing.server, pairing.code)
        .await?;
    Ok(Json(ApprovedPairing { continue_url }))
}

/// List what the caller watched or started in Beam that matches no title exactly.
///
/// One item for each season, and for each movie. A title whose providers have
/// yet to answer is not listed: it is matched by itself, or appears here.
#[kynos::get("/connections/unmatched", operation_id = "listUnmatched")]
async fn list_unmatched(
    Auth(caller): SignedIn,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<UnmatchedTitle>>, ListConnectionsError> {
    let unmatched = streaming::unmatched(&db, caller.id())
        .await
        .map_err(Internal::log)?;
    let page = page::by_id_desc(unmatched, |u| u.id, &params)?;
    Ok(Json(page.map(UnmatchedTitle::from)))
}

/// Say which title an unmatched one is.
///
/// Its first episode is the given one, and the later ones of the season
/// follow, those that wait now and those still to come, up to the last one
/// the title has. The choice is the caller's alone. A title Stacks has not
/// stored yet is fetched from its provider; when the provider is down it is
/// stored as a placeholder and filled in later.
#[kynos::post("/connections/unmatched/{id}/match", operation_id = "matchTitle")]
async fn match_title(
    Auth(caller): SignedIn,
    Path(path): Path<UnmatchedPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Json(choice): Json<TitleChoice>,
) -> Result<NoContent, MatchTitleError> {
    let title = MediaService::new(db.clone(), metadata.clone())
        .ensure_in_catalog(choice.reference.media_id())
        .await
        .map_err(|e| match e {
            MediaError::NotFound(what) => MatchTitleError::from(TitleNotFound(what)),
            MediaError::Db(e) => Internal::from(e).into(),
            other => Internal::log(other).into(),
        })?;
    let at = (choice.season.unwrap_or(1), choice.episode.unwrap_or(1));
    Receiver::new(db, metadata)
        .choose(caller.id(), path.id, &title, Some(at))
        .await?;
    Ok(NoContent)
}

/// Leave an unmatched title out, with the later episodes of its season.
#[kynos::delete("/connections/unmatched/{id}", operation_id = "dismissUnmatched")]
async fn dismiss_unmatched(
    Auth(caller): SignedIn,
    Path(path): Path<UnmatchedPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
) -> Result<NoContent, DismissUnmatchedError> {
    Receiver::new(db, metadata)
        .dismiss(caller.id(), path.id)
        .await
        .map_err(|e| match e {
            ChoiceError::NotFound => DismissUnmatchedError::UnmatchedNotFound,
            e => Internal::log(e).into(),
        })?;
    Ok(NoContent)
}

pub(crate) fn group() -> Group<App> {
    Group::new("/").tag::<Connections>().mount(kynos::routes![
        list_connections,
        delete_connection,
        list_unmatched,
        match_title,
        dismiss_unmatched,
        look_up_pairing,
        approve_pairing
    ])
}
