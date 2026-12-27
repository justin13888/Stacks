//! Bringing data into the caller's account.
//!
//! An upload (MyAnimeList XML or JSON, a TMDB JSON export, a pasted
//! MyDramaList list) is checked against its source's parser, kept, and
//! queued: a background job matches each row to a title. The result is a plan of what the import would change,
//! which the caller goes over (`decisions`) and then adopts or discards.
//! Until it is adopted the library does not change.
//!
//! A Stacks backup is restored synchronously, in one transaction, by
//! `restoreBackup` (`docs/backup-format.md`).

use std::sync::Arc;

use kynos::error::rejection::BodyRejection;
use kynos::extract::body::multipart::{FilePart, FromPart, MultipartForm, Part};
use kynos::extract::link::Link;
use kynos::middleware::catch_panic::Propagate;
use kynos::middleware::limits::body_size::BodySize;
use kynos::middleware::stack::Cons;
use kynos::prelude::*;
use kynos::response::codec::multipart::IntoPart;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use stacks_core::entity::enums::{ImportOutcome as CoreOutcome, ImportStatus as CoreStatus};
use stacks_core::entity::{import, import_item};
use stacks_core::import_export::import::matching;
use stacks_core::import_export::import::pipeline::{self, Readiness};
use stacks_core::import_export::{ImportEntry, ImportExportError};
use stacks_core::media::MetadataProvider;
use uuid::Uuid;

use crate::app::{App, Settings};
use crate::catalog::{Kind, TitleSummary, snapshot_summaries};
use crate::ids::TitleRef;
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::Internal;
use crate::security::{Caller, Reader, Writer};

mod decisions;
mod findings;
mod lists;
mod plan;
mod progress;
mod restore;
mod source;

pub use decisions::{
    AcknowledgeImportFindingsError, AdoptImportError, DecideImportItemsError, DiscardImportError,
    ImportAcknowledgement, ImportClosed, ImportDecision, ImportItemMatch, ImportItemNotFound,
    ImportItemNotResolvable, MatchImportItemError,
};
pub use findings::{FindingCounts, FindingGroup, ImportFinding};
pub use lists::{ImportEpisodeNote, ImportList, ImportListChoice, ImportListRows};
pub use plan::{
    ImportEffect, ImportField, ImportFieldPlan, ImportPlan, ImportReadiness, ImportSide,
    ImportValues, MatchMethod,
};
pub use progress::{ImportProgress, ImportWait};
pub use restore::{
    BackupUpload, LeftOutChannel, RestoreAction, RestoreBackupError, RestoreMode, RestoreParams,
    RestoreReport, RestoreTally, RestoredEntry, RestoredTitles,
};
pub use source::ImportSource;

/// Imports into the caller's library.
#[derive(Tag)]
#[tag(
    name = "imports",
    description = "Uploading a MyAnimeList or TMDB export or a pasted MyDramaList list, and following its import row by row."
)]
pub struct Imports;

/// A text part holding one of an enum's serialized names.
fn enum_part<T: DeserializeOwned>(part: Part) -> Result<T, BodyRejection> {
    let refuse = |detail: &str| BodyRejection::Schema {
        failures: [(format!("/{}", part.name), detail.to_owned())].into(),
        type_uri: None,
    };
    let text = std::str::from_utf8(&part.bytes).map_err(|_| refuse("not valid UTF-8"))?;
    serde_json::from_value(serde_json::Value::String(text.trim().to_owned()))
        .map_err(|e| refuse(&e.to_string()))
}

/// The serialized name of a unit variant, as a text part.
fn text_part<T: Serialize>(value: &T, name: &str) -> Part {
    let text = match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    };
    text.into_part(name)
}

impl FromPart for ImportSource {
    fn from_part(part: Part) -> Result<Self, BodyRejection> {
        enum_part(part)
    }
}

impl IntoPart for ImportSource {
    fn into_part(self, name: &str) -> Part {
        text_part(&self, name)
    }
}

/// An upload to import.
#[derive(Debug, Schema, kynos::MultipartForm)]
pub struct NewImport {
    pub source: ImportSource,
    /// The export file itself.
    pub file: FilePart,
}

/// Where an import stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportStatus {
    /// Queued for the background worker.
    Pending,
    /// Its rows are being matched to titles.
    Running,
    /// Every row is read, and the plan waits for `adoptImport`.
    Planned,
    /// The plan was applied to the library.
    Adopted,
    /// The caller turned the plan down.
    Discarded,
    /// The import stopped; `error` says why.
    Failed,
}

impl From<CoreStatus> for ImportStatus {
    fn from(s: CoreStatus) -> Self {
        match s {
            CoreStatus::Pending => Self::Pending,
            CoreStatus::Running => Self::Running,
            CoreStatus::Planned => Self::Planned,
            CoreStatus::Adopted => Self::Adopted,
            CoreStatus::Discarded => Self::Discarded,
            CoreStatus::Failed => Self::Failed,
        }
    }
}

/// Where an import's rows stand, filled in as the worker reads them.
/// `total` is always the sum of the others: no row is dropped.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportCounts {
    pub total: i32,
    /// Rows with a title, to be adopted.
    pub matched: i32,
    /// Rows whose plan was applied to the library.
    pub applied: i32,
    /// Rows the caller left out.
    pub set_aside: i32,
    pub unmatched: i32,
    pub failed: i32,
    /// Rows the import has yet to settle.
    pub pending_retry: i32,
}

/// An import.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct Import {
    pub id: Uuid,
    pub source: ImportSource,
    pub status: ImportStatus,
    /// The uploaded file's name, when the upload gave one.
    pub filename: Option<String>,
    /// The uploaded file's size in bytes.
    pub size: i64,
    pub counts: ImportCounts,
    /// How much of the file Stacks did not keep, which `listImportFindings`
    /// lists; `null` for an import read before Stacks recorded it.
    pub findings: Option<FindingCounts>,
    /// Why the import failed, or why it is not done yet.
    pub error: Option<String>,
    pub created_at: jiff::Timestamp,
    pub started_at: Option<jiff::Timestamp>,
    /// When it was adopted or discarded, or failed.
    pub completed_at: Option<jiff::Timestamp>,
}

impl From<&import::Model> for Import {
    fn from(i: &import::Model) -> Self {
        Self {
            id: i.id,
            source: i.source.into(),
            status: i.status.into(),
            filename: i.original_filename.clone(),
            size: i.original_size,
            counts: ImportCounts {
                total: i.total_count,
                matched: i.matched_count,
                applied: i.applied_count,
                set_aside: i.set_aside_count,
                unmatched: i.unmatched_count,
                failed: i.failed_count,
                pending_retry: (i.total_count
                    - i.matched_count
                    - i.applied_count
                    - i.set_aside_count
                    - i.unmatched_count
                    - i.failed_count)
                    .max(0),
            },
            findings: FindingCounts::of(i),
            error: i.error.clone(),
            created_at: crate::temporal::timestamp(i.created_at),
            started_at: i.started_at.map(crate::temporal::timestamp),
            completed_at: i.completed_at.map(crate::temporal::timestamp),
        }
    }
}

/// Where one row stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    /// Not processed yet.
    Pending,
    /// Waiting for the metadata provider, which was unavailable; the import retries it.
    PendingRetry,
    /// It has a title, and `plan` says what adopting it does.
    Matched,
    /// No title matched.
    Unmatched,
    /// Left out by the caller.
    SetAside,
    /// The row could not be read or matched; `error` says why.
    Failed,
    /// Its plan was applied to the library.
    Applied,
}

impl From<CoreOutcome> for ImportOutcome {
    fn from(o: CoreOutcome) -> Self {
        match o {
            CoreOutcome::Pending => Self::Pending,
            CoreOutcome::PendingRetry => Self::PendingRetry,
            CoreOutcome::Matched => Self::Matched,
            CoreOutcome::Unmatched => Self::Unmatched,
            CoreOutcome::SetAside => Self::SetAside,
            CoreOutcome::Failed => Self::Failed,
            CoreOutcome::Applied => Self::Applied,
        }
    }
}

/// What the file says about a row, for telling which title it is.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportRow {
    /// The title as the file names it.
    pub title: Option<String>,
    /// The file's own id for it: `mal:30`, `tmdb:550`, `mdl:123`.
    pub source_id: Option<String>,
    /// The numbers the file itself gives the row, when it numbers its rows:
    /// several for a row it lists more than once.
    pub numbers: Vec<i32>,
    pub kind: Option<Kind>,
    pub year: Option<i32>,
    /// The ISO 3166-1 code of the country the title is from.
    pub country: Option<String>,
    pub episodes: Option<i32>,
    /// Episodes the file counts as watched.
    pub watched: Option<i32>,
    /// The list the row is on, when that is no status here.
    pub list: Option<ImportList>,
}

impl ImportRow {
    fn from_entry(e: &ImportEntry) -> Self {
        let ids = &e.external_ids;
        let source_id = [
            ("mal", &ids.mal_id),
            ("tmdb", &ids.tmdb_id),
            ("anilist", &ids.anilist_id),
            ("imdb", &ids.imdb_id),
            ("tvdb", &ids.tvdb_id),
            ("mdl", &ids.mdl_id),
        ]
        .into_iter()
        .find_map(|(p, id)| id.as_ref().map(|id| format!("{p}:{id}")));
        Self {
            title: e.title.clone(),
            source_id,
            numbers: e.numbers.clone(),
            kind: e.kind.map(Kind::from),
            year: e.year,
            country: e.country.clone(),
            episodes: e.total_episodes,
            watched: e.progress,
            list: e.list.map(ImportList::from),
        }
    }
}

/// A title a row might be.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportCandidate {
    pub title: TitleRef,
    pub name: String,
    pub kind: Kind,
    pub year: Option<i32>,
    /// How sure the match would be, 0–1.
    #[schema(minimum = 0, maximum = 1)]
    pub confidence: f32,
    /// The title's poster, when the provider has one.
    pub poster_url: Option<String>,
}

/// One row of an import.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportItem {
    /// The row's position in the file, from 1.
    pub row: i32,
    pub outcome: ImportOutcome,
    /// What the file says about the row; `null` for a row that could not be
    /// read back.
    pub source: Option<ImportRow>,
    /// How much of the row Stacks did not keep, which `listImportFindings`
    /// lists by `row`; `null` for an import read before Stacks recorded it.
    pub findings: Option<FindingCounts>,
    /// The title the row was matched to; `null` when none was.
    pub title: Option<TitleSummary>,
    /// How sure the match is, 0–1.
    pub confidence: Option<f32>,
    /// How the title was found; `null` when none was, or for an import from
    /// before this was kept.
    pub match_method: Option<MatchMethod>,
    /// What adopting the row does to the library, or did; `null` for a row
    /// with nothing to adopt, or while the import is still being read.
    pub plan: Option<ImportPlan>,
    /// Why the plan logs other episodes than the file counts, if it does.
    pub episode_note: Option<ImportEpisodeNote>,
    /// The titles the row might be, best first: for an unmatched row, and
    /// for a row the title search matched with a confidence below 0.95,
    /// which may be the wrong one. `matchImportItem` picks another.
    pub candidates: Vec<ImportCandidate>,
    /// Why the row failed, or what a retrying row waits for.
    pub error: Option<String>,
}

impl ImportItem {
    fn new(
        item: import_item::Model,
        findings: Option<FindingCounts>,
        title: Option<TitleSummary>,
        plan: Option<ImportPlan>,
    ) -> Self {
        let candidates = matching::stored_candidates(item.candidates.clone());
        let row = pipeline::row_of(&item).ok();
        Self {
            row: item.row_number,
            outcome: item.outcome.into(),
            episode_note: row
                .as_ref()
                .filter(|_| title.is_some())
                .and_then(|e| pipeline::episode_note(&item, e))
                .map(ImportEpisodeNote::from),
            source: row.as_ref().map(ImportRow::from_entry),
            findings,
            title,
            confidence: item.confidence,
            match_method: item.matched_by.map(MatchMethod::from),
            plan,
            candidates: candidates
                .into_iter()
                .filter_map(|c| {
                    Some(ImportCandidate {
                        title: c.reference.parse().ok()?,
                        name: c.title,
                        kind: c.kind.into(),
                        year: c.year,
                        confidence: c.confidence,
                        poster_url: c.poster_url,
                    })
                })
                .collect(),
            error: item.error,
        }
    }
}

/// An import with its rows, in file order.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportDetail {
    #[serde(flatten)]
    pub import: Import,
    /// How it is getting on; `null` once it is done.
    pub progress: Option<ImportProgress>,
    /// What is left to decide before it can be adopted.
    pub readiness: ImportReadiness,
    /// The file's lists that are no status here, whose titles become what
    /// `decideImportItems` says.
    pub lists: Vec<ImportListRows>,
    /// Empty until the worker has read the file.
    pub items: Vec<ImportItem>,
}

/// Where a new import can be followed.
#[derive(Debug, HeaderParams)]
pub struct ImportLocation {
    /// The new import's `getImport` URI.
    #[header(rename = "Location")]
    pub location: String,
}

/// What `/imports/{id}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ImportPath {
    pub id: Uuid,
}

/// What `/imports/{id}/items/{row}` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ImportItemPath {
    pub id: Uuid,
    /// The row's position in the file, from 1.
    #[schema(minimum = 1)]
    pub row: i32,
}

/// No import of the caller's has that id.
#[derive(Debug, thiserror::Error, ApiError)]
#[error("no import of yours has that id")]
#[problem(base = crate::problem::BASE, status = 404, title = "Import not found")]
pub struct ImportNotFound;

/// What uploading an import can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum CreateImportError {
    /// The file is not what its `source` says: the source's parser refused it.
    #[error("{0}")]
    #[problem(status = 422, title = "Unreadable import")]
    UnreadableImport(String),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What listing imports can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ListImportsError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// What reading an import can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ImportError {
    #[error(transparent)]
    #[problem(transparent)]
    NotFound(#[from] ImportNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// Upload an export to import into the caller's library.
///
/// The library does not change yet: the import becomes a plan to look over,
/// and `adoptImport` applies it.
///
/// The file is checked against its source's parser and queued; the answer
/// is the queued import, which `Location` names. A file that is not a whole
/// list of movies and shows (a manga list, one page of several) is refused.
/// What Stacks does not keep of one it takes is listed by
/// `listImportFindings`. Uploads are capped at the deployment's import size
/// limit.
#[kynos::post("/imports", operation_id = "createImport")]
async fn create_import(
    Auth(caller): Writer,
    import_link: Link<get_import>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(settings): Inject<Arc<Settings>>,
    MultipartForm(upload): MultipartForm<NewImport>,
) -> Result<WithHeaders<Accepted<Json<Import>>, ImportLocation>, CreateImportError> {
    let caller = Caller::from(caller);
    let row = pipeline::submit(
        &db,
        caller.id(),
        upload.source.into(),
        upload.file.file_name,
        upload.file.bytes.to_vec(),
        settings.import_max_bytes,
    )
    .await
    .map_err(|e| match e {
        ImportExportError::ParseError(why) | ImportExportError::UnsupportedFormat(why) => {
            CreateImportError::UnreadableImport(why)
        }
        // The body limit is the same cap and is enforced first, so a file
        // past it never reaches here.
        other => Internal::log(other).into(),
    })?;
    let location = import_link.uri(ImportPath { id: row.id }).to_string();
    Ok(WithHeaders::new(
        Accepted::new(Json(Import::from(&row))),
        ImportLocation { location },
    ))
}

/// List the caller's imports, newest first.
#[kynos::get("/imports", operation_id = "listImports")]
async fn list_imports(
    Auth(caller): Reader,
    Query(params): Query<PageParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<Import>>, ListImportsError> {
    let caller = Caller::from(caller);
    let before: Option<Uuid> = params.after()?;
    let rows = pipeline::list_for_user(&db, caller.id(), before, u64::from(params.limit()) + 1)
        .await
        .map_err(Internal::log)?;
    let page = page::take(rows, params.limit(), |i| page::encode(&i.id));
    Ok(Json(page.map(|i| Import::from(&i))))
}

async fn own_import(
    db: &DatabaseConnection,
    user_id: Uuid,
    import_id: Uuid,
) -> Result<import::Model, ImportError> {
    pipeline::find_for_user(db, user_id, import_id)
        .await
        .map_err(Internal::log)?
        .ok_or_else(|| ImportNotFound.into())
}

/// Read one of the caller's imports, with every row and its plan.
#[kynos::get("/imports/{id}", operation_id = "getImport")]
async fn get_import(
    Auth(caller): Reader,
    Path(path): Path<ImportPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
) -> Result<Json<ImportDetail>, ImportError> {
    let user = Caller::from(caller).id();
    Ok(Json(
        ImportDetail::read(&db, user, path.id, &*metadata).await?,
    ))
}

impl ImportDetail {
    /// One of the user's imports, as it now stands.
    async fn read(
        db: &DatabaseConnection,
        user_id: Uuid,
        import_id: Uuid,
        metadata: &dyn MetadataProvider,
    ) -> Result<Self, ImportError> {
        let found = own_import(db, user_id, import_id).await?;
        let rows = pipeline::items_with_matches(db, found.id)
            .await
            .map_err(Internal::log)?;
        let matched: Vec<_> = rows.iter().filter_map(|(_, m)| m.clone()).collect();
        let summaries = snapshot_summaries(db, user_id, &matched).await?;
        let (items, titles): (Vec<import_item::Model>, Vec<_>) = rows.into_iter().unzip();
        let progress = ImportProgress::of(&found, items.iter(), metadata, chrono::Utc::now());
        let readiness = Readiness::of(&found, &items).into();
        let choices = pipeline::list_choices(&found).map_err(Internal::log)?;
        let lists = ImportListRows::of(&items, &choices);
        let findings = FindingCounts::by_row(db, found.id).await?;
        let items = items
            .into_iter()
            .zip(titles)
            .map(|(item, media)| {
                let title = media.as_ref().and_then(|m| summaries.get(&m.id).cloned());
                let plan = media.and_then(|m| ImportPlan::of(&item, m.kind, &choices));
                let findings = findings
                    .as_ref()
                    .map(|rows| rows.get(&item.row_number).copied().unwrap_or_default());
                ImportItem::new(item, findings, title, plan)
            })
            .collect();
        Ok(Self {
            import: Import::from(&found),
            progress,
            readiness,
            lists,
            items,
        })
    }
}

/// The group, with the uploads' body limit on `createImport` and
/// `restoreBackup` alone: every other operation keeps the default.
pub(crate) fn group(
    settings: &Settings,
) -> Group<App, Propagate, (), Cons<BodySize, Cons<BodySize, ()>>> {
    Group::new("/").tag::<Imports>().mount(kynos::routes![
        create_import.intercept(BodySize::new(settings.import_max_bytes)),
        restore::restore_backup.intercept(BodySize::new(settings.import_max_bytes)),
        list_imports,
        get_import,
        findings::list_import_findings,
        decisions::match_import_item,
        decisions::decide_import_items,
        decisions::acknowledge_import_findings,
        decisions::adopt_import,
        decisions::discard_import,
    ])
}
