//! Watch history shared with linked Beam servers (#222):
//!
//! - plays with the source `beam`, each with the event it came from;
//! - `beam_events`: every event a link has received, so that a repeated one
//!   changes nothing. One whose title matched nothing exactly is kept whole;
//! - `beam_outbox`: the changes a link has yet to deliver, in order;
//! - `beam_link_sync`: how far a link is with its first merge, and when it is
//!   next tried.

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
CREATE TABLE beam_events (
    id           uuid PRIMARY KEY DEFAULT uuidv7(),
    link_id      uuid NOT NULL REFERENCES beam_links (id) ON DELETE RESTRICT,
    -- The id the Beam server gave it.
    event_id     uuid NOT NULL,
    kind         text NOT NULL CHECK (kind IN ('play', 'unwatched')),
    -- When the change was made, and never later than it arrived.
    at           timestamptz NOT NULL,
    outcome      text NOT NULL DEFAULT 'ignored' CHECK (outcome IN ('applied', 'ignored', 'held')),
    -- What the event's title was matched to.
    media_id     uuid REFERENCES media (id) ON DELETE RESTRICT,
    episode_id   uuid REFERENCES episodes (id) ON DELETE RESTRICT,
    -- The whole change, while its title matches nothing exactly, and why not.
    held         jsonb,
    held_reason  text CHECK (held_reason IN ('no_match', 'several_matches', 'numbering')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT beam_events_link_event_key UNIQUE (link_id, event_id),
    CONSTRAINT beam_events_held CHECK (
        (outcome = 'held') = (held IS NOT NULL) AND (outcome = 'held') = (held_reason IS NOT NULL))
);
CREATE INDEX beam_events_unwatched_idx ON beam_events (link_id, media_id) WHERE kind = 'unwatched';
CREATE TRIGGER beam_events_set_updated_at BEFORE UPDATE ON beam_events
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE plays DROP CONSTRAINT plays_source_check;
ALTER TABLE plays
    ADD CONSTRAINT plays_source_check CHECK (source IN ('manual', 'bulk', 'import', 'beam')),
    -- NULL for a `beam` play that was restored from a backup.
    ADD COLUMN beam_event_id uuid REFERENCES beam_events (id) ON DELETE RESTRICT,
    ADD CONSTRAINT plays_beam_event_key UNIQUE (beam_event_id),
    ADD CONSTRAINT plays_beam_source CHECK (beam_event_id IS NULL OR source = 'beam');

CREATE OR REPLACE FUNCTION stacks_plays_void_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id <> OLD.id
        OR NEW.run_id <> OLD.run_id
        OR NEW.episode_id IS DISTINCT FROM OLD.episode_id
        OR NEW.watched_at IS DISTINCT FROM OLD.watched_at
        OR NEW.source <> OLD.source
        OR NEW.import_id IS DISTINCT FROM OLD.import_id
        OR NEW.beam_event_id IS DISTINCT FROM OLD.beam_event_id
        OR NEW.created_at <> OLD.created_at
    THEN
        RAISE EXCEPTION 'plays are append-only: only voided_at may be set'
            USING ERRCODE = 'restrict_violation';
    END IF;
    IF OLD.voided_at IS NOT NULL AND NEW.voided_at IS NOT NULL
        AND NEW.voided_at <> OLD.voided_at
    THEN
        RAISE EXCEPTION 'a void''s time is never rewritten; restore the play first'
            USING ERRCODE = 'restrict_violation';
    END IF;
    RETURN NEW;
END
$$;

CREATE TABLE beam_outbox (
    -- The event's id on the wire.
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    link_id     uuid NOT NULL REFERENCES beam_links (id) ON DELETE RESTRICT,
    -- The order of a link's changes: whoever adds one holds the link's row.
    seq         bigint GENERATED ALWAYS AS IDENTITY,
    kind        text NOT NULL CHECK (kind IN ('play', 'unwatched')),
    media_id    uuid NOT NULL REFERENCES media (id) ON DELETE RESTRICT,
    episode_id  uuid REFERENCES episodes (id) ON DELETE RESTRICT,
    at          timestamptz NOT NULL,
    watched_at  timestamptz,
    by_hand     boolean NOT NULL DEFAULT false,
    -- How many plays it stands for, in a first merge.
    play_count  integer CHECK (play_count >= 1),
    created_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT beam_outbox_unwatched CHECK (
        kind = 'play' OR (watched_at IS NULL AND play_count IS NULL AND NOT by_hand))
);
CREATE INDEX beam_outbox_link_seq_idx ON beam_outbox (link_id, seq);

CREATE TABLE beam_link_sync (
    link_id          uuid PRIMARY KEY REFERENCES beam_links (id) ON DELETE RESTRICT,
    -- The last title the first merge has queued: an episode, or a movie.
    merged_through   uuid,
    merged_at        timestamptz,
    attempts         integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at  timestamptz NOT NULL DEFAULT now(),
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER beam_link_sync_set_updated_at BEFORE UPDATE ON beam_link_sync
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'metadata_refresh', 'link_end', 'link_merge'));
"#;

/// A play that came from Beam has no equivalent before this migration. It
/// stays, as one the user logged.
const DOWN: &str = r#"
DELETE FROM jobs WHERE job_type = 'link_merge';
ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'metadata_refresh', 'link_end'));
DROP TABLE beam_link_sync;
DROP TABLE beam_outbox;

ALTER TABLE plays DROP CONSTRAINT plays_source_check;
ALTER TABLE plays DISABLE TRIGGER plays_void_only;
UPDATE plays SET source = 'manual', beam_event_id = NULL WHERE source = 'beam';
ALTER TABLE plays ENABLE TRIGGER plays_void_only;
CREATE OR REPLACE FUNCTION stacks_plays_void_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id <> OLD.id
        OR NEW.run_id <> OLD.run_id
        OR NEW.episode_id IS DISTINCT FROM OLD.episode_id
        OR NEW.watched_at IS DISTINCT FROM OLD.watched_at
        OR NEW.source <> OLD.source
        OR NEW.import_id IS DISTINCT FROM OLD.import_id
        OR NEW.created_at <> OLD.created_at
    THEN
        RAISE EXCEPTION 'plays are append-only: only voided_at may be set'
            USING ERRCODE = 'restrict_violation';
    END IF;
    IF OLD.voided_at IS NOT NULL AND NEW.voided_at IS NOT NULL
        AND NEW.voided_at <> OLD.voided_at
    THEN
        RAISE EXCEPTION 'a void''s time is never rewritten; restore the play first'
            USING ERRCODE = 'restrict_violation';
    END IF;
    RETURN NEW;
END
$$;
ALTER TABLE plays
    ADD CONSTRAINT plays_source_check CHECK (source IN ('manual', 'bulk', 'import')),
    DROP CONSTRAINT plays_beam_source,
    DROP COLUMN beam_event_id;
DROP TABLE beam_events;
"#;
