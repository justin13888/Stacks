//! Links between a Stacks and a Beam account (#221):
//!
//! - `beam_links`: the links, ended ones included;
//! - `beam_pairings`: a pairing the user approved, until it expires. Its id
//!   becomes the link's. Codes and confirmations are stored hashed.
//!
//! `peer` is the name the administrator gave the Beam server, as in
//! `peer_status`.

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
CREATE TABLE beam_links (
    id                 uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id            uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    peer               text NOT NULL CHECK (length(btrim(peer)) > 0),
    state              text NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'ended')),
    beam_account_id    text NOT NULL CHECK (length(beam_account_id) > 0),
    beam_account_name  text NOT NULL,
    ended_at           timestamptz,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT beam_links_ended CHECK ((state = 'ended') = (ended_at IS NOT NULL))
);
CREATE UNIQUE INDEX beam_links_active_user_key ON beam_links (user_id, peer)
    WHERE state = 'active';
CREATE UNIQUE INDEX beam_links_active_account_key ON beam_links (peer, beam_account_id)
    WHERE state = 'active';
CREATE INDEX beam_links_user_id_idx ON beam_links (user_id);
CREATE TRIGGER beam_links_set_updated_at BEFORE UPDATE ON beam_links
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

CREATE TABLE beam_pairings (
    id                 uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id            uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    peer               text NOT NULL CHECK (length(btrim(peer)) > 0),
    code_hash          text NOT NULL CHECK (code_hash ~ '^[0-9a-f]{64}$'),
    -- These three are known once the Beam server has accepted the code.
    confirmation_hash  text CHECK (confirmation_hash ~ '^[0-9a-f]{64}$'),
    beam_account_id    text CHECK (length(beam_account_id) > 0),
    beam_account_name  text,
    expires_at         timestamptz NOT NULL,
    confirmed_at       timestamptz,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT beam_pairings_code_key UNIQUE (code_hash),
    CONSTRAINT beam_pairings_redeemed CHECK (
        num_nulls(confirmation_hash, beam_account_id, beam_account_name) IN (0, 3)),
    CONSTRAINT beam_pairings_confirmed CHECK (
        confirmed_at IS NULL OR confirmation_hash IS NOT NULL)
);
CREATE INDEX beam_pairings_user_id_idx ON beam_pairings (user_id);
CREATE INDEX beam_pairings_expires_at_idx ON beam_pairings (expires_at);
CREATE TRIGGER beam_pairings_set_updated_at BEFORE UPDATE ON beam_pairings
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();

ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'metadata_refresh', 'link_end'));
"#;

const DOWN: &str = r#"
DELETE FROM jobs WHERE job_type = 'link_end';
ALTER TABLE jobs DROP CONSTRAINT jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
    CHECK (job_type IN ('import', 'metadata_refresh'));
DROP TABLE beam_pairings;
DROP TABLE beam_links;
"#;
