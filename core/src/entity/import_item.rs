use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

use super::enums::{ImportOutcome, MatchMethod};

/// One row of an import: what the file says, the title it was matched to,
/// and what its owner chose for it.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "import_items")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub import_id: Uuid,
    pub row_number: i32,
    /// The row in Stacks' terms, as the parser read it
    /// ([`crate::import_export::ImportEntry`]).
    pub raw: Json,
    /// The row as the file writes it; `None` for one read before it was kept.
    pub original: Option<String>,
    pub outcome: ImportOutcome,
    pub matched_media_id: Option<Uuid>,
    pub confidence: Option<f32>,
    /// How `matched_media_id` was found; `None` for a row matched before that
    /// was kept.
    pub matched_by: Option<MatchMethod>,
    /// What an unmatched row might be, best first (see
    /// [`crate::import_export::import::matching::Candidate`]).
    pub candidates: Option<Json>,
    pub error: Option<String>,
    /// What the owner decided field by field
    /// ([`crate::import_export::import::plan::Choices`]).
    pub choices: Json,
    /// The library the row's plan was worked out against
    /// ([`crate::import_export::import::plan::Snapshot`]).
    pub snapshot: Option<Json>,
    /// Whether the row looks to be about a later season of the title it is
    /// matched to, so its episodes are not the title's first ones.
    pub later_season: bool,
    /// Whether the owner says it is about the first season all the same.
    pub first_season: bool,
    /// The episodes the owner says were watched, where the file counts none.
    pub marked_watched: Option<i32>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
