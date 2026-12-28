//! Beam servers as peers (#220). Which ones there are is configuration; the
//! database holds only what has to outlive a restart:
//!
//! - `peer_nonces`: the nonce of every signed request that was accepted, until
//!   the request could no longer be. It is what makes a replay fail;
//! - `peer_status`: how each peer was doing when last heard from, by the name
//!   the administrator gave it.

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
CREATE TABLE peer_nonces (
    id           uuid PRIMARY KEY DEFAULT uuidv7(),
    fingerprint  text NOT NULL CHECK (fingerprint ~ '^sha256:[0-9a-f]{64}$'),
    nonce        text NOT NULL CHECK (length(nonce) > 0),
    keep_until   timestamptz NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT peer_nonces_key UNIQUE (fingerprint, nonce)
);
CREATE INDEX peer_nonces_keep_until_idx ON peer_nonces (keep_until);

CREATE TABLE peer_status (
    id                     uuid PRIMARY KEY DEFAULT uuidv7(),
    name                   text NOT NULL CHECK (length(btrim(name)) > 0),
    reachable              boolean,
    checked_at             timestamptz,
    last_contact_at        timestamptz,
    clock_difference_secs  bigint,
    last_error             text,
    last_failed_at         timestamptz,
    created_at             timestamptz NOT NULL DEFAULT now(),
    updated_at             timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT peer_status_key UNIQUE (name),
    CONSTRAINT peer_status_checked CHECK ((reachable IS NULL) = (checked_at IS NULL)),
    CONSTRAINT peer_status_failed CHECK ((last_error IS NULL) = (last_failed_at IS NULL))
);
CREATE TRIGGER peer_status_set_updated_at BEFORE UPDATE ON peer_status
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
"#;

const DOWN: &str = r#"
DROP TABLE peer_status;
DROP TABLE peer_nonces;
"#;
