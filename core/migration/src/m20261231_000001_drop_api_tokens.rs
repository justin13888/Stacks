//! API tokens are gone: the session is the only credential. Every token is
//! deleted with its table.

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

const UP: &str = "DROP TABLE api_tokens;";

/// The table as the baseline made it. Its tokens are not recoverable.
const DOWN: &str = r#"
CREATE TABLE api_tokens (
    id            uuid PRIMARY KEY DEFAULT uuidv7(),
    user_id       uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    name          text NOT NULL CHECK (length(btrim(name)) > 0),
    token_prefix  text NOT NULL CHECK (token_prefix LIKE 'stk\_%'),
    lookup_hash   text NOT NULL UNIQUE CHECK (lookup_hash ~ '^[0-9a-f]{64}$'),
    scopes        text[] NOT NULL CHECK (
        cardinality(scopes) > 0 AND scopes <@ ARRAY['read', 'write', 'admin']::text[]),
    expires_at    timestamptz,
    last_used_at  timestamptz,
    revoked_at    timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX api_tokens_user_id_idx ON api_tokens (user_id);
CREATE TRIGGER api_tokens_set_updated_at BEFORE UPDATE ON api_tokens
    FOR EACH ROW EXECUTE FUNCTION stacks_set_updated_at();
"#;
