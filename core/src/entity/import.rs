use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

use super::enums::{ImportSource, ImportStatus};

/// One uploaded import. The original file is kept (up to the configured size
/// cap) so an import can be re-examined or re-run later.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "imports")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub user_id: Uuid,
    pub source: ImportSource,
    pub status: ImportStatus,
    pub original_filename: Option<String>,
    #[serde(skip)]
    pub original_file: Option<Vec<u8>>,
    pub original_size: i64,
    pub total_count: i32,
    pub matched_count: i32,
    pub applied_count: i32,
    pub set_aside_count: i32,
    pub unmatched_count: i32,
    pub failed_count: i32,
    /// The parts of the file Stacks did not keep, as
    /// [`crate::import_export::import::report::Finding`]s in the order they
    /// were read;
    /// `None` for an import read before they were recorded.
    pub findings: Option<Json>,
    /// How many of `findings` Stacks has no place for.
    pub no_place_count: Option<i32>,
    /// How many of `findings` are unexpected.
    pub unexpected_count: Option<i32>,
    /// The places in `findings`, from 0, of the unexpected parts the owner
    /// has seen; adopting the plan needs all of them.
    pub acknowledged: Vec<i32>,
    /// What the owner chose for the lists that are no status of Stacks'
    /// ([`crate::import_export::import::pipeline::ListChoices`]).
    pub list_choices: Json,
    pub error: Option<String>,
    pub started_at: Option<DateTimeWithTimeZone>,
    pub completed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
