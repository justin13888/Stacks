//! An import becomes a plan its owner adopts: what each row was matched by,
//! what the owner chose for it, and the library it was worked out against.
//!
//! Until now an import changed the library as it matched. An import that was
//! still under way (or whose job gave up) becomes a plan: a row it already
//! applied stays in the library and is matched like any other, so its plan
//! shows nothing left to change. One that had finished is adopted, as it is.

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
ALTER TABLE imports DROP CONSTRAINT imports_status_check;
ALTER TABLE import_items DROP CONSTRAINT import_items_outcome_check;

UPDATE import_items i SET outcome = CASE
        WHEN i.outcome = 'skipped' AND (m.status = 'completed' OR i.matched_media_id IS NULL)
            THEN 'set_aside'
        ELSE 'matched'
    END
FROM imports m
WHERE m.id = i.import_id
    AND (i.outcome = 'skipped' OR (i.outcome = 'applied' AND m.status <> 'completed'));
UPDATE imports SET status = 'adopted' WHERE status = 'completed';

ALTER TABLE imports
    ADD CONSTRAINT imports_status_check CHECK (status IN (
        'pending', 'running', 'planned', 'adopted', 'discarded', 'failed')),
    DROP COLUMN conflict_strategy,
    ADD COLUMN matched_count integer NOT NULL DEFAULT 0 CHECK (matched_count >= 0),
    -- The places in `findings`, from 0, of the unexpected parts the owner
    -- has seen.
    ADD COLUMN acknowledged integer[] NOT NULL DEFAULT '{}';
ALTER TABLE imports RENAME COLUMN skipped_count TO set_aside_count;

ALTER TABLE import_items
    ADD CONSTRAINT import_items_outcome_check CHECK (outcome IN (
        'pending', 'pending_retry', 'matched', 'unmatched', 'set_aside', 'failed', 'applied')),
    ADD COLUMN matched_by text CHECK (matched_by IN (
        'catalog_link', 'earlier_import', 'tmdb_id', 'mal_link', 'title', 'hand')),
    -- `{"score": "file", "notes": "library"}`: the fields the owner decided.
    ADD COLUMN choices jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(choices) = 'object'),
    -- The library's side of the title when the plan was worked out.
    ADD COLUMN snapshot jsonb CHECK (jsonb_typeof(snapshot) = 'object');

UPDATE imports m SET
    matched_count = (SELECT count(*) FROM import_items WHERE import_id = m.id AND outcome = 'matched'),
    applied_count = (SELECT count(*) FROM import_items WHERE import_id = m.id AND outcome = 'applied'),
    set_aside_count = (SELECT count(*) FROM import_items WHERE import_id = m.id AND outcome = 'set_aside')
WHERE status <> 'adopted';
"#;

/// A plan nobody adopted has no equivalent before this migration: it goes
/// back to `failed`, its rows to `unmatched`, and nothing reaches the library.
const DOWN: &str = r#"
ALTER TABLE imports DROP CONSTRAINT imports_status_check;
ALTER TABLE import_items DROP CONSTRAINT import_items_outcome_check;

UPDATE import_items SET outcome = 'skipped' WHERE outcome = 'set_aside';
UPDATE import_items SET outcome = 'unmatched', matched_media_id = NULL, confidence = NULL
    WHERE outcome = 'matched';
UPDATE imports SET status = 'completed' WHERE status = 'adopted';
UPDATE imports SET status = 'failed', error = 'the plan was not adopted'
    WHERE status IN ('planned', 'discarded');
UPDATE imports SET unmatched_count = unmatched_count + matched_count;

ALTER TABLE imports RENAME COLUMN set_aside_count TO skipped_count;
ALTER TABLE imports
    ADD CONSTRAINT imports_status_check CHECK (status IN (
        'pending', 'running', 'completed', 'failed')),
    ADD COLUMN conflict_strategy text NOT NULL DEFAULT 'skip'
        CHECK (conflict_strategy IN ('skip', 'overwrite', 'merge')),
    DROP COLUMN matched_count,
    DROP COLUMN acknowledged;
ALTER TABLE import_items
    ADD CONSTRAINT import_items_outcome_check CHECK (outcome IN (
        'pending', 'pending_retry', 'applied', 'skipped', 'unmatched', 'failed')),
    DROP COLUMN matched_by,
    DROP COLUMN choices,
    DROP COLUMN snapshot;
"#;
