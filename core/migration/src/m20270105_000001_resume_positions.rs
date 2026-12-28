//! Resume positions from linked Beam servers (#224):
//!
//! - `resume_positions`: where each user stopped in a movie or an episode,
//!   whether or not the title is in their library;
//! - `beam_events` and `beam_outbox` with `progress`, a change of one.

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
CREATE TABLE resume_positions (
    id           uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    media_id     uuid NOT NULL REFERENCES media (id) ON DELETE RESTRICT,
    -- NULL for a movie.
    episode_id   uuid REFERENCES episodes (id) ON DELETE RESTRICT,
    -- NULL once it was cleared. The row stays, so that an older position that
    -- arrives late does not come back.
    position_ms  bigint CHECK (position_ms >= 0),
    duration_ms  bigint CHECK (duration_ms > 0),
    changed_at   timestamptz NOT NULL,
    -- The link the change came over, and NULL for one made here.
    link_id      uuid REFERENCES beam_links (id) ON DELETE RESTRICT,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT resume_positions_title_key UNIQUE NULLS NOT DISTINCT (user_id, media_id, episode_id),
    CONSTRAINT resume_positions_cleared CHECK (position_ms IS NOT NULL OR duration_ms IS NULL)
);
CREATE TRIGGER resume_positions_set_updated_at BEFORE UPDATE ON resume_positions
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE beam_events DROP CONSTRAINT beam_events_kind_check;
ALTER TABLE beam_events ADD CONSTRAINT beam_events_kind_check
    CHECK (kind IN ('play', 'unwatched', 'progress'));
-- Every position that arrives asks for the changes to its title.
DROP INDEX beam_events_unwatched_idx;
CREATE INDEX beam_events_title_idx ON beam_events (link_id, media_id);

ALTER TABLE beam_outbox DROP CONSTRAINT beam_outbox_kind_check;
ALTER TABLE beam_outbox
    ADD CONSTRAINT beam_outbox_kind_check CHECK (kind IN ('play', 'unwatched', 'progress')),
    -- NULL in a `progress` that clears it.
    ADD COLUMN position_ms bigint CHECK (position_ms >= 0),
    ADD COLUMN duration_ms bigint CHECK (duration_ms > 0),
    -- When a `progress` was delivered. It stays for a while, so that the next
    -- one of its title is not sent too soon.
    ADD COLUMN sent_at timestamptz,
    ADD CONSTRAINT beam_outbox_progress CHECK (
        (kind = 'progress' OR (position_ms IS NULL AND sent_at IS NULL))
        AND (position_ms IS NOT NULL OR duration_ms IS NULL));
"#;

/// A position that was not sent has no equivalent before this migration.
const DOWN: &str = r#"
DELETE FROM beam_outbox WHERE kind = 'progress';
ALTER TABLE beam_outbox
    DROP CONSTRAINT beam_outbox_progress,
    DROP CONSTRAINT beam_outbox_kind_check,
    DROP COLUMN position_ms,
    DROP COLUMN duration_ms,
    DROP COLUMN sent_at,
    ADD CONSTRAINT beam_outbox_kind_check CHECK (kind IN ('play', 'unwatched'));

DELETE FROM beam_events WHERE kind = 'progress';
DROP INDEX beam_events_title_idx;
CREATE INDEX beam_events_unwatched_idx ON beam_events (link_id, media_id) WHERE kind = 'unwatched';
ALTER TABLE beam_events DROP CONSTRAINT beam_events_kind_check;
ALTER TABLE beam_events ADD CONSTRAINT beam_events_kind_check CHECK (kind IN ('play', 'unwatched'));

DROP TABLE resume_positions;
"#;
