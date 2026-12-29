//! The cast and crew of a title, kept with the rest of its catalog snapshot.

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
-- `{"cast": [{"name": "…", "roles": ["…"], "photo_url": "…"}], "crew": […]}`.
-- Null until the title's credits are fetched, which its next refresh does.
ALTER TABLE media
    ADD COLUMN credits jsonb CHECK (jsonb_typeof(credits) = 'object');
"#;

const DOWN: &str = r#"
ALTER TABLE media DROP COLUMN credits;
"#;
