pub use sea_orm_migration::prelude::*;

// Append-only after v0.1.0: add new migrations after the baseline, never edit
// one that has shipped. See the header of `m20261101_000001_baseline`.
mod m20261101_000001_baseline;
mod m20261227_000001_import_source;
mod m20261228_000001_notification_outbox;
mod m20261229_000001_import_plans;
mod m20261230_000001_mdl_import;
mod m20261231_000001_drop_api_tokens;
mod m20270101_000001_peers;
mod m20270102_000001_beam_links;
mod m20270103_000001_beam_sync;
mod m20270104_000001_anime_matches;
mod m20270105_000001_resume_positions;
mod m20270106_000001_title_credits;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261101_000001_baseline::Migration),
            Box::new(m20261227_000001_import_source::Migration),
            Box::new(m20261228_000001_notification_outbox::Migration),
            Box::new(m20261229_000001_import_plans::Migration),
            Box::new(m20261230_000001_mdl_import::Migration),
            Box::new(m20261231_000001_drop_api_tokens::Migration),
            Box::new(m20270101_000001_peers::Migration),
            Box::new(m20270102_000001_beam_links::Migration),
            Box::new(m20270103_000001_beam_sync::Migration),
            Box::new(m20270104_000001_anime_matches::Migration),
            Box::new(m20270105_000001_resume_positions::Migration),
            Box::new(m20270106_000001_title_credits::Migration),
        ]
    }
}
