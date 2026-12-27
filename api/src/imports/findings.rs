//! The parts of an imported file Stacks did not keep.

use std::collections::HashMap;

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::entity::import;
use stacks_core::import_export::import::pipeline;
use stacks_core::import_export::import::report;
use uuid::Uuid;

use super::{ImportError, ImportNotFound, own_import};
use crate::page::{self, InvalidCursor, Page, PageParams};
use crate::problem::Internal;
use crate::security::{Caller, Reader};

/// How many parts of a file, or of one of its rows, Stacks did not keep.
/// Every other part was used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct FindingCounts {
    /// Fields the source is known to write, which Stacks has no place for.
    pub no_place: i32,
    /// Fields Stacks does not know, and values it cannot read.
    pub unexpected: i32,
}

impl FindingCounts {
    pub(super) fn of(import: &import::Model) -> Option<Self> {
        Some(Self {
            no_place: import.no_place_count?,
            unexpected: import.unexpected_count?,
        })
    }

    /// Each row's own, for the rows that have any; `None` for an import read
    /// before findings were recorded.
    pub(super) async fn by_row(
        db: &DatabaseConnection,
        import_id: Uuid,
    ) -> Result<Option<HashMap<i32, Self>>, Internal> {
        let findings = pipeline::findings(db, import_id)
            .await
            .map_err(Internal::log)?;
        Ok(findings.map(|findings| {
            let mut rows: HashMap<i32, Self> = HashMap::new();
            for finding in findings {
                let Some(row) = finding.row else { continue };
                let counts = rows.entry(row).or_default();
                match finding.group {
                    report::FindingGroup::NoPlace => counts.no_place += 1,
                    report::FindingGroup::Unexpected => counts.unexpected += 1,
                }
            }
            rows
        }))
    }
}

/// Why Stacks did not keep a part of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize, kynos::ParamValue)]
#[serde(rename_all = "snake_case")]
pub enum FindingGroup {
    /// The source is known to write it, and Stacks has no place for it.
    NoPlace,
    /// Stacks does not know the field, or cannot read its value.
    Unexpected,
}

impl From<report::FindingGroup> for FindingGroup {
    fn from(g: report::FindingGroup) -> Self {
        match g {
            report::FindingGroup::NoPlace => Self::NoPlace,
            report::FindingGroup::Unexpected => Self::Unexpected,
        }
    }
}

/// A part of an imported file Stacks did not keep.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct ImportFinding {
    /// Its place among the import's findings, from 1.
    pub number: i32,
    pub group: FindingGroup,
    /// The row it belongs to, from 1; `null` for a part of the file itself.
    pub row: Option<i32>,
    /// Where in the file it is: a JSONPath (`$.data[0].list_status.priority`)
    /// or, in XML, an XPath (`/myanimelist/anime[1]/my_priority`); in a pasted
    /// list, its line (`line 43, cell 2`).
    pub path: String,
    /// The value as the file writes it: JSON text, or an XML element's text.
    pub value: String,
    /// Why it is unexpected; `null` for a part with no place.
    pub reason: Option<String>,
    /// Whether the caller has acknowledged it, with
    /// `acknowledgeImportFindings`. Only an unexpected part needs it.
    pub acknowledged: bool,
}

impl ImportFinding {
    fn new(at: usize, f: report::Finding, acknowledged: &[i32]) -> Self {
        let at = i32::try_from(at).unwrap_or(i32::MAX);
        Self {
            number: at.saturating_add(1),
            group: f.group.into(),
            row: f.row,
            path: f.path,
            value: f.value,
            reason: f.reason,
            // Kept in order.
            acknowledged: acknowledged.binary_search(&at).is_ok(),
        }
    }
}

/// What `/imports/{id}/findings` captures.
#[derive(Debug, Schema, PathParams)]
pub struct ImportFindingsPath {
    pub id: Uuid,
}

/// Which findings to list.
#[derive(Debug, Default, Schema, QueryParams)]
pub struct ImportFindingsParams {
    /// Only this group; both when left out.
    pub group: Option<FindingGroup>,
    /// Only this row's, from 1; every row's, and the file's own, when left
    /// out.
    #[schema(minimum = 1)]
    pub row: Option<i32>,
    /// The `next_cursor` of the previous page. Omit for the first page.
    pub cursor: Option<String>,
    /// At most this many items (default 50).
    #[schema(minimum = 1, maximum = 200)]
    pub limit: Option<u32>,
}

/// What listing an import's findings can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ListImportFindingsError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    NotFound(#[from] ImportNotFound),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// List the parts of an import's file that Stacks did not keep.
///
/// Every part of the file is either used or listed here, in the order it was
/// read. The list is complete from the upload on, and only what is
/// acknowledged ever changes. It is empty for an import read before Stacks recorded findings, whose
/// `findings` is `null`.
#[kynos::get("/imports/{id}/findings", operation_id = "listImportFindings")]
pub(super) async fn list_import_findings(
    Auth(caller): Reader,
    Path(path): Path<ImportFindingsPath>,
    Query(params): Query<ImportFindingsParams>,
    Inject(db): Inject<DatabaseConnection>,
) -> Result<Json<Page<ImportFinding>>, ListImportFindingsError> {
    let caller = Caller::from(caller);
    let paging = PageParams {
        cursor: params.cursor,
        limit: params.limit,
    };
    // A finding's place in the stored list, which never changes.
    let after: Option<usize> = paging.after()?;
    let found = own_import(&db, caller.id(), path.id)
        .await
        .map_err(|e| match e {
            ImportError::NotFound(e) => ListImportFindingsError::from(e),
            ImportError::Internal(e) => e.into(),
        })?;
    let findings = pipeline::findings(&db, found.id)
        .await
        .map_err(Internal::log)?
        .unwrap_or_default();
    let window: Vec<(usize, ImportFinding)> = findings
        .into_iter()
        .enumerate()
        .filter(|(at, _)| after.is_none_or(|after| *at > after))
        .filter(|(_, f)| params.row.is_none_or(|row| f.row == Some(row)))
        .map(|(at, f)| (at, ImportFinding::new(at, f, &found.acknowledged)))
        .filter(|(_, f)| params.group.is_none_or(|group| f.group == group))
        .take(paging.limit() as usize + 1)
        .collect();
    let page = page::take(window, paging.limit(), |(at, _)| page::encode(at));
    Ok(Json(page.map(|(_, finding)| finding)))
}
