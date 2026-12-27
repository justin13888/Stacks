//! What an imported file said, beside what Stacks made of it: each row's own
//! words, and the parts of the file Stacks did not keep.
//!
//! Every column is null for an import read before this migration.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}

const UP: &str = r#"
-- `original` is text, not jsonb: it is the row byte for byte, XML included.
ALTER TABLE import_items ADD COLUMN original text;

-- `[{"group": "no_place" | "unexpected", "row": 1, "path": "$[0].score",
--    "value": "11", "reason": "…"}]`, in the order read, and how many of each.
ALTER TABLE imports
    ADD COLUMN findings          jsonb CHECK (jsonb_typeof(findings) = 'array'),
    ADD COLUMN no_place_count    integer CHECK (no_place_count >= 0),
    ADD COLUMN unexpected_count  integer CHECK (unexpected_count >= 0),
    ADD CONSTRAINT imports_findings_counted CHECK (
        (findings IS NULL) = (no_place_count IS NULL)
        AND (findings IS NULL) = (unexpected_count IS NULL));
"#;

const DOWN: &str = r#"
ALTER TABLE imports
    DROP CONSTRAINT imports_findings_counted,
    DROP COLUMN findings,
    DROP COLUMN no_place_count,
    DROP COLUMN unexpected_count;
ALTER TABLE import_items DROP COLUMN original;
"#;
