//! Bringing data into the caller's account.
//!
//! An upload (MyAnimeList XML or JSON, a TMDB JSON export) is checked
//! against its source's parser, kept, and queued: a background job matches
//! each row to a title and applies it under the chosen conflict strategy.
//! The import and its rows can be watched while it runs, and a row no title
//! matched with certainty keeps its candidates and is resolved by hand.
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
use stacks_core::entity::enums::{
    ImportOutcome as CoreOutcome, ImportSource as CoreSource, ImportStatus as CoreStatus,
};
use stacks_core::entity::{import, import_item};
use stacks_core::import_export::import::ImportPipeline;
use stacks_core::import_export::import::apply::Unapplied;
use stacks_core::import_export::import::matching;
use stacks_core::import_export::import::pipeline::{self, ResolveError};
use stacks_core::import_export::{ImportEntry, ImportExportError};
use stacks_core::media::MetadataProvider;
use uuid::Uuid;

use crate::app::{App, Settings};
use crate::catalog::{Kind, TitleSummary, snapshot_summaries};
use crate::ids::TitleRef;
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::{Internal, TitleNotFound};
use crate::security::{Caller, Reader, Writer};

mod progress;
mod restore;
mod strategy;

pub use progress::{ImportProgress, ImportWait};
pub use restore::{
    BackupUpload, LeftOutChannel, RestoreAction, RestoreBackupError, RestoreMode, RestoreParams,
    RestoreReport, RestoreTally, RestoredEntry, RestoredTitles,
};
pub use strategy::ConflictStrategy;

/// Imports into the caller's library.
#[derive(Tag)]
#[tag(
    name = "imports",
    description = "Uploading a MyAnimeList or TMDB export, and following its import row by row."
)]
pub struct Imports;

/// Where an upload came from, which says how it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    /// MyAnimeList's own XML export (decompressed).
    MalXml,
    /// MyAnimeList API v2's anime list (one page, or an array of pages).
    MalJson,
    /// TMDB account lists: the rated, watchlist and favourite endpoints'
    /// responses, keyed by endpoint or on their own.
    TmdbJson,
}

impl From<ImportSource> for CoreSource {
    fn from(s: ImportSource) -> Self {
        match s {
            ImportSource::MalXml => Self::MalXml,
            ImportSource::MalJson => Self::MalJson,
            ImportSource::TmdbJson => Self::TmdbJson,
        }
    }
}

impl From<CoreSource> for ImportSource {
    fn from(s: CoreSource) -> Self {
        match s {
            CoreSource::MalXml => Self::MalXml,
            CoreSource::MalJson => Self::MalJson,
            CoreSource::TmdbJson => Self::TmdbJson,
        }
    }
}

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

impl FromPart for ConflictStrategy {
    fn from_part(part: Part) -> Result<Self, BodyRejection> {
        enum_part(part)
    }
}

impl IntoPart for ConflictStrategy {
    fn into_part(self, name: &str) -> Part {
        text_part(&self, name)
    }
}

/// An upload to import.
#[derive(Debug, Schema, kynos::MultipartForm)]
pub struct NewImport {
    pub source: ImportSource,
    /// `skip` when left out.
    pub conflict_strategy: Option<ConflictStrategy>,
    /// The export file itself.
    pub file: FilePart,
}

/// Where an import stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportStatus {
    /// Queued for the background worker.
    Pending,
    Running,
    /// Every row has an outcome.
    Completed,
    /// The import stopped; `error` says why.
    Failed,
}

impl From<CoreStatus> for ImportStatus {
    fn from(s: CoreStatus) -> Self {
        match s {
            CoreStatus::Pending => Self::Pending,
            CoreStatus::Running => Self::Running,
            CoreStatus::Completed => Self::Completed,
            CoreStatus::Failed => Self::Failed,
        }
    }
}

/// How an import's rows turned out, filled in as the worker reads them.
/// `total` is always the sum of the others: no row is dropped.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportCounts {
    pub total: i32,
    pub applied: i32,
    pub skipped: i32,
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
    pub conflict_strategy: ConflictStrategy,
    /// The uploaded file's name, when the upload gave one.
    pub filename: Option<String>,
    /// The uploaded file's size in bytes.
    pub size: i64,
    pub counts: ImportCounts,
    /// Why the import failed, or why it is not done yet.
    pub error: Option<String>,
    pub created_at: jiff::Timestamp,
    pub started_at: Option<jiff::Timestamp>,
    pub completed_at: Option<jiff::Timestamp>,
}

impl From<&import::Model> for Import {
    fn from(i: &import::Model) -> Self {
        Self {
            id: i.id,
            source: i.source.into(),
            status: i.status.into(),
            conflict_strategy: i.conflict_strategy.into(),
            filename: i.original_filename.clone(),
            size: i.original_size,
            counts: ImportCounts {
                total: i.total_count,
                applied: i.applied_count,
                skipped: i.skipped_count,
                unmatched: i.unmatched_count,
                failed: i.failed_count,
                pending_retry: (i.total_count
                    - i.applied_count
                    - i.skipped_count
                    - i.unmatched_count
                    - i.failed_count)
                    .max(0),
            },
            error: i.error.clone(),
            created_at: crate::temporal::timestamp(i.created_at),
            started_at: i.started_at.map(crate::temporal::timestamp),
            completed_at: i.completed_at.map(crate::temporal::timestamp),
        }
    }
}

/// What became of one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    /// Not processed yet.
    Pending,
    /// Waiting for the metadata provider, which was unavailable; the import retries it.
    PendingRetry,
    /// Applied to the library.
    Applied,
    /// Matched, and left alone by the conflict strategy.
    Skipped,
    /// No title matched.
    Unmatched,
    /// Processing the row failed; `error` says why.
    Failed,
}

impl From<CoreOutcome> for ImportOutcome {
    fn from(o: CoreOutcome) -> Self {
        match o {
            CoreOutcome::Pending => Self::Pending,
            CoreOutcome::PendingRetry => Self::PendingRetry,
            CoreOutcome::Applied => Self::Applied,
            CoreOutcome::Skipped => Self::Skipped,
            CoreOutcome::Unmatched => Self::Unmatched,
            CoreOutcome::Failed => Self::Failed,
        }
    }
}

/// What the file says about a row, for telling which title it is.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportRow {
    /// The title as the file names it.
    pub title: Option<String>,
    /// The file's own id for it: `mal:30`, `tmdb:550`.
    pub source_id: Option<String>,
    pub kind: Option<Kind>,
    pub year: Option<i32>,
    pub episodes: Option<i32>,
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
        ]
        .into_iter()
        .find_map(|(p, id)| id.as_ref().map(|id| format!("{p}:{id}")));
        Self {
            title: e.title.clone(),
            source_id,
            kind: e.kind.map(Kind::from),
            year: e.year,
            episodes: e.total_episodes,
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
    /// The title the row was matched to; `null` when none was.
    pub title: Option<TitleSummary>,
    /// How sure the match is, 0–1.
    pub confidence: Option<f32>,
    /// The titles the row might be, best first: for an unmatched row, and
    /// for a row the title search matched with a confidence below 0.95,
    /// which may be the wrong one. Resolve or re-point it with
    /// `resolveImportItem`.
    pub candidates: Vec<ImportCandidate>,
    /// Why the row failed, or what a retrying row waits for.
    pub error: Option<String>,
}

impl ImportItem {
    fn new(item: import_item::Model, title: Option<TitleSummary>) -> Self {
        let candidates = matching::stored_candidates(item.candidates.clone());
        Self {
            row: item.row_number,
            outcome: item.outcome.into(),
            source: pipeline::row_of(&item)
                .ok()
                .map(|e| ImportRow::from_entry(&e)),
            title,
            confidence: item.confidence,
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

/// What re-pointing a row did to the entry of the title it had before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviousEntry {
    /// The row had added the entry, and nothing else was on it: it went
    /// back to the trash, its plays voided.
    Trashed,
    /// The entry stays in the library with only the row's plays voided: it
    /// was there before the import, or it carries something else (another
    /// play, a later change, a tag).
    Kept,
    /// The entry was already in the trash; the row's plays on it are voided.
    Absent,
}

impl From<Unapplied> for PreviousEntry {
    fn from(u: Unapplied) -> Self {
        match u {
            Unapplied::Trashed => Self::Trashed,
            Unapplied::Kept => Self::Kept,
            Unapplied::Absent => Self::Absent,
        }
    }
}

/// A row resolved by hand, as it now stands.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ResolvedImportItem {
    #[serde(flatten)]
    pub item: ImportItem,
    /// What became of the old title's entry when the row was re-pointed;
    /// `null` when the row had no other title.
    pub previous_entry: Option<PreviousEntry>,
}

/// An import with its rows, in file order.
#[derive(Clone, Debug, PartialEq, Schema, Serialize, Deserialize)]
pub struct ImportDetail {
    #[serde(flatten)]
    pub import: Import,
    /// How it is getting on; `null` once it is done.
    pub progress: Option<ImportProgress>,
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

/// What to do with a row, chosen by hand.
#[derive(Debug, Schema, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ImportItemResolution {
    /// Match the row to `title`. A row that already has another title is
    /// re-pointed: the plays it logged on the old title are voided, and an
    /// entry it added to the library goes to the trash unless something
    /// else is on it.
    Match {
        /// The title the row is.
        title: TitleRef,
    },
    /// Set the row aside: it becomes `skipped`, with no title, and keeps its
    /// candidates. Only a row with no title applied can be skipped.
    // A struct variant, so `deny_unknown_fields` refuses a stray `title`.
    Skip {},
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

/// What resolving a row can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum ResolveImportItemError {
    #[error(transparent)]
    #[problem(transparent)]
    ImportNotFound(#[from] ImportNotFound),
    /// The import has no row with that number.
    #[error("the import has no row with that number")]
    #[problem(status = 404, title = "Import item not found")]
    ImportItemNotFound,
    #[error(transparent)]
    #[problem(transparent)]
    TitleNotFound(#[from] TitleNotFound),
    /// The import has not read the row yet, or a row to skip already has a
    /// title.
    #[error("{0}")]
    #[problem(status = 409, title = "Import item not resolvable")]
    ImportItemNotResolvable(String),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// Upload an export to import into the caller's library.
///
/// The file is checked against its source's parser and queued; the answer
/// is the queued import, which `Location` names. Uploads are capped at the
/// deployment's import size limit.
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
        upload.conflict_strategy.unwrap_or_default().into(),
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

/// Read one of the caller's imports, with every row and what became of it.
#[kynos::get("/imports/{id}", operation_id = "getImport")]
async fn get_import(
    Auth(caller): Reader,
    Path(path): Path<ImportPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
) -> Result<Json<ImportDetail>, ImportError> {
    let caller = Caller::from(caller);
    let found = own_import(&db, caller.id(), path.id).await?;
    let rows = pipeline::items_with_matches(&db, found.id)
        .await
        .map_err(Internal::log)?;
    let matched: Vec<_> = rows.iter().filter_map(|(_, m)| m.clone()).collect();
    let summaries = snapshot_summaries(&db, caller.id(), &matched).await?;
    let items_read = rows.iter().map(|(item, _)| item);
    let progress = ImportProgress::of(&found, items_read, &*metadata, chrono::Utc::now());
    let items = rows
        .into_iter()
        .map(|(item, _): (import_item::Model, _)| {
            let title = item
                .matched_media_id
                .and_then(|id| summaries.get(&id).cloned());
            ImportItem::new(item, title)
        })
        .collect();
    Ok(Json(ImportDetail {
        import: Import::from(&found),
        progress,
        items,
    }))
}

impl From<ResolveError> for ResolveImportItemError {
    fn from(e: ResolveError) -> Self {
        match e {
            ResolveError::NoSuchRow => Self::ImportItemNotFound,
            e @ ResolveError::NotResolvable { .. } => Self::ImportItemNotResolvable(e.to_string()),
            ResolveError::TitleNotFound(why) => TitleNotFound(why).into(),
            ResolveError::Other(e) => Internal::log(e).into(),
        }
    }
}

/// Resolve an import row by hand: match it to a title, or skip it.
///
/// `{"action": "match", "title": …}` applies the row to the library under the import's
/// conflict strategy, and the title is remembered for the caller's next
/// import of the same MyAnimeList id. A row that already has another title
/// (a low-confidence match, say) is re-pointed: what it did to the old
/// title's entry is taken back first: its plays are voided, and no other
/// play. An entry it added goes back to the trash only when nothing else is
/// on it (no other live play, no change since the row was applied, no tag);
/// otherwise it stays in the library, and `previous_entry` says which.
/// Changes it made to an entry already in the library stay in that entry's
/// history. `{"action": "skip"}` sets a row no title was applied for aside
/// as `skipped`. Either way the import's counts move with the row, and the
/// answer is the row as it now stands.
#[kynos::patch("/imports/{id}/items/{row}", operation_id = "resolveImportItem")]
async fn resolve_import_item(
    Auth(caller): Writer,
    Path(path): Path<ImportItemPath>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(metadata): Inject<Arc<dyn MetadataProvider>>,
    Json(resolution): Json<ImportItemResolution>,
) -> Result<Json<ResolvedImportItem>, ResolveImportItemError> {
    let caller = Caller::from(caller);
    let found = own_import(&db, caller.id(), path.id)
        .await
        .map_err(|e| match e {
            ImportError::NotFound(e) => ResolveImportItemError::from(e),
            ImportError::Internal(e) => e.into(),
        })?;
    let pipeline = ImportPipeline::new(db.clone(), metadata);
    let (item, media, previous) = match resolution {
        ImportItemResolution::Match { title } => {
            let resolved = pipeline
                .resolve_item(found.id, path.row, title.media_id())
                .await?;
            (resolved.item, Some(resolved.media), resolved.previous)
        }
        ImportItemResolution::Skip {} => {
            (pipeline.skip_item(found.id, path.row).await?, None, None)
        }
    };
    let title = match media {
        Some(media) => snapshot_summaries(&db, caller.id(), std::slice::from_ref(&media))
            .await?
            .get(&media.id)
            .cloned(),
        None => None,
    };
    Ok(Json(ResolvedImportItem {
        item: ImportItem::new(item, title),
        previous_entry: previous.map(PreviousEntry::from),
    }))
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
        resolve_import_item,
    ])
}
