//! Importing a pasted MyDramaList list: the source itself, what its owner
//! chose for the lists that are no status of Stacks', and what is known of a
//! row's episodes beyond its file.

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
ALTER TABLE imports DROP CONSTRAINT imports_source_check;
ALTER TABLE imports
    ADD CONSTRAINT imports_source_check CHECK (source IN (
        'mal_xml', 'mal_json', 'tmdb_json', 'mdl_paste')),
    -- `{"undecided": "planning" | "blocklist" | "set_aside"}`: what the
    -- titles of each list become.
    ADD COLUMN list_choices jsonb NOT NULL DEFAULT '{}'
        CHECK (jsonb_typeof(list_choices) = 'object');

ALTER TABLE import_items
    -- The row looks to be about a later season of the title it is matched to,
    -- so its episodes are not that title's first ones.
    ADD COLUMN later_season boolean NOT NULL DEFAULT false,
    -- The owner says it is about the first season all the same.
    ADD COLUMN first_season boolean NOT NULL DEFAULT false,
    -- The episodes the owner says were watched, where the file counts none.
    ADD COLUMN marked_watched integer CHECK (marked_watched > 0);
"#;

/// A pasted list has no equivalent before this migration. Its import stays on
/// record as a TMDB one, which it was matched on; a plan nobody adopted fails,
/// so nothing of it reaches the library.
const DOWN: &str = r#"
UPDATE imports SET status = 'failed', error = 'a MyDramaList list cannot be read'
    WHERE source = 'mdl_paste' AND status IN ('pending', 'running', 'planned');
UPDATE imports SET source = 'tmdb_json' WHERE source = 'mdl_paste';
ALTER TABLE imports DROP CONSTRAINT imports_source_check;
ALTER TABLE imports
    ADD CONSTRAINT imports_source_check CHECK (source IN ('mal_xml', 'mal_json', 'tmdb_json')),
    DROP COLUMN list_choices;
ALTER TABLE import_items
    DROP COLUMN later_season,
    DROP COLUMN first_season,
    DROP COLUMN marked_watched;
"#;
