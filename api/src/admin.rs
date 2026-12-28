//! Administering the deployment: accounts, the background job queue, whether
//! notifications are getting out, and how the Beam servers are doing.
//!
//! Every operation here takes the [`Administrator`] guard: an administrator's
//! session.

use std::sync::Arc;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::auth::AuthService;
use stacks_core::entity::enums::{JobStatus as CoreJobStatus, JobType as CoreJobType};
use stacks_core::entity::{job, user};
use stacks_core::jobs::{JobError, repo as jobs_repo};
use stacks_core::notifications::{Channels, outbox};
use stacks_core::peers::{Peers, status as peer_status};
use stacks_core::user::{PurgeConfirmation, UserError, UserService, purge};
use stacks_link::PeerAddress;
use stacks_link::verify::CLOCK_SKEW_SECS;
use uuid::Uuid;

use crate::account::Role;
use crate::app::App;
use crate::notifications::NotificationChannelKind;
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::Internal;
use crate::security::Administrator;

/// Administering the deployment.
#[derive(Tag)]
#[tag(
    name = "admin",
    description = "Accounts, the background job queue, notification delivery and Beam servers, for administrators."
)]
pub struct Admin;

// ------------------------------------------------------------------ accounts

/// An account, as an administrator sees it.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct AdminUser {
    pub id: Uuid,
    pub display_name: String,
    /// The email the identity provider reported, if any.
    pub email: Option<String>,
    pub role: Role,
    /// When the account was deactivated; `null` while it is active.
    pub deactivated_at: Option<jiff::Timestamp>,
    pub created_at: jiff::Timestamp,
}

impl From<&user::Model> for AdminUser {
    fn from(u: &user::Model) -> Self {
        Self {
            id: u.id,
            display_name: u.display_name.clone(),
            email: u.email.clone(),
            role: u.role.into(),
            deactivated_at: u.deactivated_at.map(crate::temporal::timestamp),
            created_at: crate::temporal::timestamp(u.created_at),
        }
    }
}

/// A change to an account. Members left out are unchanged.
#[derive(Debug, Default, Schema, Serialize, Deserialize)]
pub struct AdminUserPatch {
    pub role: Option<Role>,
    /// `true` stops the account authenticating and ends every one of its
    /// sessions; `false` lets it sign in again. Its data is untouched either
    /// way.
    pub deactivated: Option<bool>,
}

/// What `/admin/users/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct UserPath {
    pub id: Uuid,
}

/// What a listing can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ListError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What changing an account can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum UpdateUserError {
    /// No account has that id.
    #[error("no account has that id")]
    #[problem(status = 404, title = "User not found")]
    UserNotFound,
    /// An administrator tried to demote or deactivate their own account.
    #[error("an administrator cannot demote or deactivate their own account")]
    #[problem(status = 409, title = "Cannot change own account")]
    CannotChangeOwnAccount,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// How a purge is confirmed.
#[derive(Debug, Schema, QueryParams)]
pub struct PurgeParams {
    /// The account's id, repeated. Anything else refuses the purge.
    pub confirm: Uuid,
}

/// What purging an account can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum PurgeUserError {
    /// No account has that id.
    #[error("no account has that id")]
    #[problem(status = 404, title = "User not found")]
    UserNotFound,
    /// An administrator tried to purge their own account.
    #[error("an administrator cannot purge their own account")]
    #[problem(status = 409, title = "Cannot purge own account")]
    CannotPurgeOwnAccount,
    /// The account is still active: deactivate it first.
    #[error("the account must be deactivated before it can be purged")]
    #[problem(status = 409, title = "User not deactivated")]
    UserNotDeactivated,
    /// `confirm` is not the account's id.
    #[error("the confirmation is not the account's id")]
    #[problem(status = 422, title = "Purge not confirmed")]
    PurgeNotConfirmed,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// The SQL page after the request's cursor: one row more than the limit, so
/// [`page::take`] can tell whether another page follows.
fn sql_page(params: &PageParams) -> Result<(Option<Uuid>, u64), InvalidCursor> {
    Ok((params.after::<Uuid>()?, u64::from(params.limit()) + 1))
}

/// List every account, newest first.
#[kynos::get("/admin/users", operation_id = "listUsers")]
async fn list_users(
    Auth(_caller): Administrator,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<AdminUser>>, ListError> {
    let (before, limit) = sql_page(&params)?;
    let users = UserService::new(db)
        .page(before, limit)
        .await
        .map_err(Internal::log)?;
    let page = page::take(users, params.limit(), |u| page::encode(&u.id));
    Ok(Json(page.map(|u| AdminUser::from(&u))))
}

/// Change an account's role, or deactivate or reactivate it.
///
/// Deactivating ends every session of the account at once, and it cannot
/// sign in while it stays deactivated. Its links with Beam servers are
/// suspended for as long. An administrator cannot
/// demote or deactivate their own account.
#[kynos::patch("/admin/users/{id}", operation_id = "updateUser")]
async fn update_user(
    Auth(caller): Administrator,
    Path(path): Path<UserPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(auth): Inject<Arc<AuthService>>,
    Json(patch): Json<AdminUserPatch>,
) -> Result<Json<AdminUser>, UpdateUserError> {
    let updated = UserService::new(db)
        .administer(
            caller.id(),
            path.id,
            patch.role.map(Into::into),
            patch.deactivated,
        )
        .await
        .map_err(|e| match e {
            UserError::NotFound => UpdateUserError::UserNotFound,
            UserError::CannotChangeOwnAccount => UpdateUserError::CannotChangeOwnAccount,
            other => Internal::log(other).into(),
        })?;
    if patch.deactivated == Some(true) {
        auth.end_all_sessions(updated.id)
            .await
            .map_err(Internal::log)?;
    }
    Ok(Json(AdminUser::from(&updated)))
}

/// Permanently delete an account and everything it owns.
///
/// The account must already be deactivated, and `confirm` must repeat its
/// id. Its library, history, lists, tags, blocklist, imports, notification
/// settings, queued jobs and sessions are all removed in one
/// transaction; the shared catalog stays. Its links with Beam servers end, and
/// those servers are told. This cannot be undone, and an administrator cannot
/// purge their own account.
#[kynos::delete("/admin/users/{id}", operation_id = "purgeUser")]
async fn purge_user(
    Auth(caller): Administrator,
    Path(path): Path<UserPath>,
    Query(params): Query<PurgeParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<NoContent, PurgeUserError> {
    let confirm = PurgeConfirmation {
        user_id: path.id,
        confirmed_id: params.confirm,
    };
    purge(&db, caller.id(), confirm)
        .await
        .map_err(|e| match e {
            UserError::NotFound => PurgeUserError::UserNotFound,
            UserError::CannotPurgeOwnAccount => PurgeUserError::CannotPurgeOwnAccount,
            UserError::PurgeRequiresDeactivation => PurgeUserError::UserNotDeactivated,
            UserError::PurgeNotConfirmed => PurgeUserError::PurgeNotConfirmed,
            other => Internal::log(other).into(),
        })?;
    Ok(NoContent)
}

// ---------------------------------------------------------------------- jobs

/// What a background job does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize, kynos::ParamValue)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    /// Processes an uploaded import.
    Import,
    /// Refreshes stale catalog snapshots from the providers.
    MetadataRefresh,
    /// Tells a Beam server that a link was ended here.
    LinkEnd,
    /// Telling a Beam server what the user of a new link had watched.
    LinkMerge,
}

impl From<CoreJobType> for JobType {
    fn from(t: CoreJobType) -> Self {
        match t {
            CoreJobType::Import => Self::Import,
            CoreJobType::MetadataRefresh => Self::MetadataRefresh,
            CoreJobType::LinkEnd => Self::LinkEnd,
            CoreJobType::LinkMerge => Self::LinkMerge,
        }
    }
}

impl From<JobType> for CoreJobType {
    fn from(t: JobType) -> Self {
        match t {
            JobType::Import => Self::Import,
            JobType::MetadataRefresh => Self::MetadataRefresh,
            JobType::LinkEnd => Self::LinkEnd,
            JobType::LinkMerge => Self::LinkMerge,
        }
    }
}

/// Where a job is in the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize, kynos::ParamValue)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    /// Waiting for `run_at`, or for a worker.
    Pending,
    /// Claimed by a worker.
    Running,
    Completed,
    /// Out of attempts; `error` says why. Only a failed job can be retried.
    Failed,
}

impl From<CoreJobStatus> for JobStatus {
    fn from(s: CoreJobStatus) -> Self {
        match s {
            CoreJobStatus::Pending => Self::Pending,
            CoreJobStatus::Running => Self::Running,
            CoreJobStatus::Completed => Self::Completed,
            CoreJobStatus::Failed => Self::Failed,
        }
    }
}

impl From<JobStatus> for CoreJobStatus {
    fn from(s: JobStatus) -> Self {
        match s {
            JobStatus::Pending => Self::Pending,
            JobStatus::Running => Self::Running,
            JobStatus::Completed => Self::Completed,
            JobStatus::Failed => Self::Failed,
        }
    }
}

/// A background job. Its payload is not shown: it can carry what a job
/// needs and nobody else should read.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub job_type: JobType,
    pub status: JobStatus,
    /// Attempts made so far.
    pub attempts: i32,
    /// Attempts allowed before the job fails for good.
    pub max_attempts: i32,
    /// When the job is next due to run.
    pub run_at: jiff::Timestamp,
    /// When the current or last attempt started.
    pub started_at: Option<jiff::Timestamp>,
    /// When the job completed or failed for good.
    pub completed_at: Option<jiff::Timestamp>,
    /// The last attempt's failure, if any.
    pub error: Option<String>,
    pub created_at: jiff::Timestamp,
}

impl From<&job::Model> for Job {
    fn from(j: &job::Model) -> Self {
        Self {
            id: j.id,
            job_type: j.job_type.into(),
            status: j.status.into(),
            attempts: j.attempts,
            max_attempts: j.max_attempts,
            run_at: crate::temporal::timestamp(j.run_at),
            started_at: j.started_at.map(crate::temporal::timestamp),
            completed_at: j.completed_at.map(crate::temporal::timestamp),
            error: j.error.clone(),
            created_at: crate::temporal::timestamp(j.created_at),
        }
    }
}

/// How the job list is filtered and paged.
#[derive(Debug, Default, Schema, QueryParams)]
pub struct JobListParams {
    /// Only jobs in this state.
    pub status: Option<JobStatus>,
    /// Only jobs of this type.
    #[param(rename = "type")]
    pub job_type: Option<JobType>,
    /// The `next_cursor` of the previous page. Omit for the first page.
    pub cursor: Option<String>,
    /// At most this many items (default 50).
    #[schema(minimum = 1, maximum = 200)]
    pub limit: Option<u32>,
}

/// What `/admin/jobs/{id}…` captures.
#[derive(Debug, Schema, PathParams)]
pub struct JobPath {
    pub id: Uuid,
}

/// What retrying a job can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum RetryJobError {
    /// No job has that id.
    #[error("no job has that id")]
    #[problem(status = 404, title = "Job not found")]
    JobNotFound,
    /// The job is not failed: it is still queued, running, or done.
    #[error("only a failed job can be retried; this one is {job_status}")]
    #[problem(status = 409, title = "Job not retryable")]
    JobNotRetryable {
        /// The job's current state.
        #[problem(extension)]
        job_status: String,
    },
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// List background jobs, newest first.
#[kynos::get("/admin/jobs", operation_id = "listJobs")]
async fn list_jobs(
    Auth(_caller): Administrator,
    Query(params): Query<JobListParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<Job>>, ListError> {
    let paging = PageParams {
        cursor: params.cursor,
        limit: params.limit,
    };
    let (before, limit) = sql_page(&paging)?;
    let filter = jobs_repo::JobFilter {
        status: params.status.map(Into::into),
        job_type: params.job_type.map(Into::into),
    };
    let jobs = jobs_repo::page_jobs(&db, filter, before, limit)
        .await
        .map_err(Internal::log)?;
    let page = page::take(jobs, paging.limit(), |j| page::encode(&j.id));
    Ok(Json(page.map(|j| Job::from(&j))))
}

/// Retry a failed job: it is queued again, due now, with a fresh attempt
/// budget.
#[kynos::post("/admin/jobs/{id}/retries", operation_id = "retryJob")]
async fn retry_job(
    Auth(_caller): Administrator,
    Path(path): Path<JobPath>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Accepted<Json<Job>>, RetryJobError> {
    let job = jobs_repo::retry_job(&db, path.id)
        .await
        .map_err(|e| match e {
            JobError::NotFound => RetryJobError::JobNotFound,
            JobError::NotRetryable(status) => RetryJobError::JobNotRetryable {
                job_status: status.as_str().to_owned(),
            },
            other => Internal::log(other).into(),
        })?;
    Ok(Accepted::new(Json(Job::from(&job))))
}

// ------------------------------------------------------------- notifications

/// Whether a channel is working.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelState {
    /// Not checked yet; the check runs at startup.
    Unchecked,
    /// The server answered and took the credentials.
    Up,
    /// The server could not be used; `error` says why. Alerts wait.
    Down,
}

/// How a configured channel is doing. No member holds a secret, an address
/// or a message.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct ChannelDelivery {
    pub channel: NotificationChannelKind,
    pub state: ChannelState,
    /// When the server was last checked or used.
    pub checked_at: Option<jiff::Timestamp>,
    /// Why the channel is down.
    pub error: Option<String>,
    /// Alerts not delivered yet.
    pub waiting: u64,
    /// When the oldest of them was raised.
    pub oldest_waiting_at: Option<jiff::Timestamp>,
    /// Messages whose last attempt failed; each is tried again.
    pub failing: u64,
    /// The latest of those failures, and when it was.
    pub last_error: Option<String>,
    pub last_failed_at: Option<jiff::Timestamp>,
}

/// Whether notifications are getting out.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct NotificationDelivery {
    /// One per configured channel; empty when none is.
    pub channels: Vec<ChannelDelivery>,
}

/// What reading the delivery status can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum NotificationDeliveryError {
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// Read how each configured notification channel is doing.
#[kynos::get(
    "/admin/notification-delivery",
    operation_id = "getNotificationDelivery"
)]
async fn get_notification_delivery(
    Auth(_caller): Administrator,
    Inject(db): Inject<DatabaseConnection>,
    Inject(channels): Inject<Arc<Channels>>,
) -> Result<Json<NotificationDelivery>, NotificationDeliveryError> {
    let mut found = Vec::new();
    for channel in channels.configured() {
        let health = channels.health(channel);
        let backlog = outbox::backlog(&db, channel).await.map_err(Internal::log)?;
        found.push(ChannelDelivery {
            channel: channel.into(),
            state: match health.up {
                None => ChannelState::Unchecked,
                Some(true) => ChannelState::Up,
                Some(false) => ChannelState::Down,
            },
            checked_at: health.checked_at.map(crate::temporal::timestamp),
            error: health.error,
            waiting: backlog.waiting,
            oldest_waiting_at: backlog.oldest.map(crate::temporal::timestamp),
            failing: backlog.failing,
            last_error: backlog.last_error,
            last_failed_at: backlog.last_failed_at.map(crate::temporal::timestamp),
        });
    }
    Ok(Json(NotificationDelivery { channels: found }))
}

// -------------------------------------------------------------- Beam servers

/// Whether a Beam server is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerState {
    /// Not checked yet; the first check runs at startup.
    Unchecked,
    /// It answered the last check with the configured key.
    Up,
    /// It did not; `last_error` says why.
    Down,
}

/// A Beam server the configuration names, and how it is doing. No member is
/// secret.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct AdminPeer {
    pub name: String,
    /// The address its users open.
    pub address: String,
    /// The address this server calls.
    pub server_address: String,
    /// The fingerprint its key has to have.
    pub fingerprint: String,
    pub state: PeerState,
    /// When it was last checked.
    pub checked_at: Option<jiff::Timestamp>,
    /// When it last passed a check, or sent a request that was accepted.
    pub last_contact_at: Option<jiff::Timestamp>,
    /// How many seconds its clock is ahead of this server's; negative when it
    /// is behind.
    pub clock_difference_seconds: Option<i64>,
    /// Why the last failed check failed, and when it was. Kept once the
    /// server is back.
    pub last_error: Option<String>,
    pub last_failed_at: Option<jiff::Timestamp>,
}

/// This server's link key and the Beam servers it trusts.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct AdminPeers {
    /// The fingerprint of this server's own key, for the administrator of a
    /// Beam server. `null` when it has no key.
    pub fingerprint: Option<String>,
    /// How many seconds one server's clock may be ahead of the other's before
    /// the server that is behind refuses its signed requests.
    pub clock_tolerance_seconds: i64,
    /// Every configured Beam server; empty when none is.
    pub beam_servers: Vec<AdminPeer>,
}

/// What reading the Beam servers can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum PeersError {
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// An address as an administrator writes it, without the final slash.
fn origin(address: &PeerAddress) -> String {
    address.as_url().as_str().trim_end_matches('/').to_owned()
}

/// Read this server's link fingerprint and how each Beam server is doing.
#[kynos::get("/admin/peers", operation_id = "getPeers")]
async fn get_peers(
    Auth(_caller): Administrator,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
) -> Result<Json<AdminPeers>, PeersError> {
    let mut found = peer_status::of(&db, &peers).await.map_err(Internal::log)?;
    let beam_servers = peers.beam_servers().iter().map(|peer| {
        let status = found.remove(peer.name());
        let status = status.as_ref();
        AdminPeer {
            name: peer.name().to_owned(),
            address: origin(peer.address()),
            server_address: origin(peer.server_address()),
            fingerprint: peer.fingerprint().to_string(),
            state: match status.and_then(|s| s.reachable) {
                None => PeerState::Unchecked,
                Some(true) => PeerState::Up,
                Some(false) => PeerState::Down,
            },
            checked_at: status
                .and_then(|s| s.checked_at)
                .map(crate::temporal::timestamp),
            last_contact_at: status
                .and_then(|s| s.last_contact_at)
                .map(crate::temporal::timestamp),
            clock_difference_seconds: status.and_then(|s| s.clock_difference_secs),
            last_error: status.and_then(|s| s.last_error.clone()),
            last_failed_at: status
                .and_then(|s| s.last_failed_at)
                .map(crate::temporal::timestamp),
        }
    });
    Ok(Json(AdminPeers {
        fingerprint: peers.public_key().map(|key| key.fingerprint().to_string()),
        clock_tolerance_seconds: CLOCK_SKEW_SECS,
        beam_servers: beam_servers.collect(),
    }))
}

pub(crate) fn group() -> Group<App> {
    Group::new("/").tag::<Admin>().mount(kynos::routes![
        list_users,
        update_user,
        purge_user,
        list_jobs,
        retry_job,
        get_notification_delivery,
        get_peers,
    ])
}
