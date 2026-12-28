//! Writing adopted plans to the library.
//!
//! Every plan of an import is written in the caller's one transaction, with
//! the `entry_events` of any other library change. Nothing here decides
//! anything: a [`Plan`] says what to write, and the caller has made sure the
//! library is still the one it was worked out against. Rows of one kind go
//! in together, so a list of thousands costs few statements.

use std::collections::{BTreeSet, HashMap};

use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseTransaction, DbBackend, DbErr, EntityTrait,
    FromQueryResult, IntoActiveModel, QueryFilter, Statement,
};
use uuid::Uuid;

use super::library::Tracked;
use super::plan::{Plan, Plays};
use crate::blocklist;
use crate::db::{INSERT_CHUNK, now};
use crate::entity::enums::{EntryEventKind, EntryStatus, PlaySource};
use crate::entity::{entry_tag, library_entry, play, tag, watch_run};
use crate::library::{events, plays, repo};
use crate::media::catalog;
use crate::streaming::outbox::{self, Queued, To};
use crate::tags;

/// Writes the plans of one import, all for different titles.
pub(super) struct Adoption<'a> {
    pub txn: &'a DatabaseTransaction,
    pub user_id: Uuid,
    pub import_id: Uuid,
}

/// The current run of an entry its plan logs plays in.
struct Logging<'a> {
    media_id: Uuid,
    entry_id: Uuid,
    run_id: Uuid,
    plan: &'a Plan,
}

impl Adoption<'_> {
    /// Write each plan to its title, given with what the library holds for it
    /// (its entry locked).
    pub async fn write(
        &self,
        plans: &[(Uuid, Plan)],
        library: &HashMap<Uuid, Tracked>,
    ) -> Result<(), DbErr> {
        let created = self.create(plans).await?;
        let mut entries: HashMap<Uuid, Uuid> = HashMap::new();
        for (media_id, plan) in plans {
            if let Some(held) = library.get(media_id) {
                self.update(plan, held).await?;
                entries.insert(*media_id, held.entry.id);
            }
        }
        entries.extend(created.iter().map(|e| (e.media_id, e.id)));

        let opened = self.open_runs(plans, &entries).await?;
        let mut logging = Vec::new();
        for (media_id, plan) in plans.iter().filter(|(_, p)| p.logs > 0) {
            let entry_id = entry_of(&entries, *media_id)?;
            let run_id = match opened.get(&entry_id) {
                Some(run) => *run,
                None => {
                    repo::current_run(self.txn, entry_id)
                        .await?
                        .ok_or_else(|| missing("run", *media_id))?
                        .id
                }
            };
            logging.push(Logging {
                media_id: *media_id,
                entry_id,
                run_id,
                plan,
            });
        }
        self.log(&logging).await?;
        self.block(plans).await?;
        self.tag(plans, &entries).await
    }

    /// The entries of titles new to the library.
    async fn create(&self, plans: &[(Uuid, Plan)]) -> Result<Vec<library_entry::Model>, DbErr> {
        let at = now();
        let created: Vec<library_entry::Model> = plans
            .iter()
            .filter(|(_, plan)| plan.writes.create)
            .map(|(media_id, Plan { result, .. })| library_entry::Model {
                id: Uuid::now_v7(),
                user_id: self.user_id,
                media_id: *media_id,
                status: result.status.unwrap_or(EntryStatus::Planning),
                score: result.score,
                favourite: result.favourite.unwrap_or(false),
                notes: result.notes.clone(),
                deleted_at: None,
                created_at: at,
                updated_at: at,
            })
            .collect();
        for chunk in created.chunks(INSERT_CHUNK) {
            let rows = chunk
                .iter()
                .map(|e| e.clone().into_active_model().reset_all());
            library_entry::Entity::insert_many(rows)
                .exec(self.txn)
                .await?;
        }
        let events: Vec<_> = created.iter().map(|e| (e.id, e)).collect();
        self.record(EntryEventKind::EntryCreated, &events).await?;
        Ok(created)
    }

    /// The changes to an entry that is there, and to its first run.
    async fn update(&self, plan: &Plan, held: &Tracked) -> Result<(), DbErr> {
        let writes = &plan.writes;
        let mut entry = held.entry.clone();
        if writes.restore {
            let after = repo::set_deleted(self.txn, entry.id, false).await?;
            self.change(EntryEventKind::EntryRestored, entry.id, &entry, &after)
                .await?;
            entry = after;
        }
        if let Some(am) = writes.entry.to_update(&entry) {
            let after = am.update(self.txn).await?;
            self.change(EntryEventKind::EntryUpdated, entry.id, &entry, &after)
                .await?;
        }
        if let Some(run) = &held.first_run
            && let Some(am) = writes.first_run.to_update(run)
        {
            let after = am.update(self.txn).await?;
            self.change(EntryEventKind::RunUpdated, entry.id, run, &after)
                .await?;
        }
        Ok(())
    }

    /// The runs the plans open, answering the last of each entry's.
    async fn open_runs(
        &self,
        plans: &[(Uuid, Plan)],
        entries: &HashMap<Uuid, Uuid>,
    ) -> Result<HashMap<Uuid, Uuid>, DbErr> {
        let at = now();
        let mut runs = Vec::new();
        for (media_id, plan) in plans {
            for run in &plan.writes.new_runs {
                runs.push(watch_run::Model {
                    id: Uuid::now_v7(),
                    entry_id: entry_of(entries, *media_id)?,
                    run_number: run.number,
                    started_on: run.started.map(|d| d.date),
                    started_precision: run.started.map(|d| d.precision),
                    completed_on: run.completed.map(|d| d.date),
                    completed_precision: run.completed.map(|d| d.precision),
                    created_at: at,
                    updated_at: at,
                });
            }
        }
        for chunk in runs.chunks(INSERT_CHUNK) {
            let rows = chunk
                .iter()
                .map(|r| r.clone().into_active_model().reset_all());
            watch_run::Entity::insert_many(rows).exec(self.txn).await?;
        }
        let events: Vec<_> = runs.iter().map(|r| (r.entry_id, r)).collect();
        self.record(EntryEventKind::RunStarted, &events).await?;
        // In order, so the last of an entry's runs is the one kept.
        Ok(runs.iter().map(|r| (r.entry_id, r.id)).collect())
    }

    /// The plays, linked to the import, and queued for the user's linked
    /// servers.
    async fn log(&self, logging: &[Logging<'_>]) -> Result<(), DbErr> {
        let episodes = self.episodes(logging).await?;
        let at = now();
        let mut logged: Vec<(Uuid, play::Model)> = Vec::new();
        let mut queued = Vec::new();
        for Logging {
            media_id,
            entry_id,
            run_id,
            plan,
        } in logging
        {
            let watched: Vec<Option<Uuid>> = match &plan.writes.plays {
                Plays::None => Vec::new(),
                Plays::Movie => vec![None],
                Plays::Episodes(numbers) => numbers
                    .iter()
                    .map(|n| {
                        let id = episodes.get(&(*media_id, *n)).copied();
                        id.map(Some).ok_or_else(|| missing("episode", *media_id))
                    })
                    .collect::<Result<_, _>>()?,
            };
            logged.extend(watched.into_iter().map(|episode_id| {
                let play = play::Model {
                    id: Uuid::now_v7(),
                    run_id: *run_id,
                    episode_id,
                    watched_at: plan.writes.watched_at,
                    source: PlaySource::Import,
                    import_id: Some(self.import_id),
                    beam_event_id: None,
                    voided_at: None,
                    created_at: at,
                    updated_at: at,
                };
                queued.push(Queued::play(*media_id, &play));
                (*entry_id, play)
            }));
        }
        let rows: Vec<play::Model> = logged.iter().map(|(_, p)| p.clone()).collect();
        plays::insert_plays(self.txn, &rows).await?;
        self.record(EntryEventKind::PlayLogged, &logged).await?;
        outbox::queue(self.txn, self.user_id, To::AllBut(None), queued).await
    }

    /// The ids of the season 1 episodes the plans log, by title and number,
    /// made where the catalog has none yet.
    async fn episodes(&self, logging: &[Logging<'_>]) -> Result<HashMap<(Uuid, i32), Uuid>, DbErr> {
        let wanted: Vec<(Uuid, i32)> = logging
            .iter()
            .filter_map(|l| match &l.plan.writes.plays {
                Plays::Episodes(numbers) => Some((l.media_id, *numbers.last()?)),
                _ => None,
            })
            .collect();
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }
        catalog::ensure_first_seasons(self.txn, &wanted).await?;
        #[derive(FromQueryResult)]
        struct Numbered {
            media_id: Uuid,
            number: i32,
            id: Uuid,
        }
        let titles: Vec<Uuid> = wanted.iter().map(|(id, _)| *id).collect();
        let found = Numbered::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT e.media_id, e.number, e.id FROM episodes e \
             JOIN seasons s ON s.id = e.season_id \
             WHERE s.number = 1 AND e.media_id = ANY($1)",
            [titles.into()],
        ))
        .all(self.txn)
        .await?;
        Ok(found
            .into_iter()
            .map(|e| ((e.media_id, e.number), e.id))
            .collect())
    }

    /// The tags, made where the user has none of that name.
    async fn tag(
        &self,
        plans: &[(Uuid, Plan)],
        entries: &HashMap<Uuid, Uuid>,
    ) -> Result<(), DbErr> {
        let names: BTreeSet<&String> = plans.iter().flat_map(|(_, p)| &p.writes.tags).collect();
        if names.is_empty() {
            return Ok(());
        }
        for name in &names {
            tags::repo::ensure_tag(self.txn, self.user_id, name).await?;
        }
        let ids: HashMap<String, Uuid> = tag::Entity::find()
            .filter(tag::Column::UserId.eq(self.user_id))
            .all(self.txn)
            .await?
            .into_iter()
            .map(|t| (t.name, t.id))
            .collect();
        let mut assigned = Vec::new();
        for (media_id, plan) in plans {
            for name in &plan.writes.tags {
                assigned.push(entry_tag::ActiveModel {
                    id: Set(Uuid::now_v7()),
                    entry_id: Set(entry_of(entries, *media_id)?),
                    tag_id: Set(*ids.get(name).ok_or_else(|| missing("tag", *media_id))?),
                    created_at: NotSet,
                    updated_at: NotSet,
                });
            }
        }
        for chunk in assigned.chunks(INSERT_CHUNK) {
            entry_tag::Entity::insert_many(chunk.to_vec())
                .on_conflict_do_nothing_on([entry_tag::Column::EntryId, entry_tag::Column::TagId])
                .exec(self.txn)
                .await?;
        }
        Ok(())
    }

    /// The titles that go on the blocklist.
    async fn block(&self, plans: &[(Uuid, Plan)]) -> Result<(), DbErr> {
        for (media_id, _) in plans.iter().filter(|(_, p)| p.writes.block) {
            blocklist::repo::insert_block(self.txn, self.user_id, *media_id).await?;
        }
        Ok(())
    }

    async fn record<A: serde::Serialize>(
        &self,
        kind: EntryEventKind,
        afters: &[(Uuid, A)],
    ) -> Result<(), DbErr> {
        events::record_many(self.txn, self.user_id, kind, afters).await
    }

    async fn change<M: serde::Serialize>(
        &self,
        kind: EntryEventKind,
        entry_id: Uuid,
        before: &M,
        after: &M,
    ) -> Result<(), DbErr> {
        events::record(
            self.txn,
            entry_id,
            self.user_id,
            kind,
            Some(before),
            Some(after),
        )
        .await?;
        Ok(())
    }
}

/// A row this transaction has just written or locked, that is not there.
fn missing(what: &str, media_id: Uuid) -> DbErr {
    DbErr::RecordNotFound(format!("the {what} of title {media_id}"))
}

fn entry_of(entries: &HashMap<Uuid, Uuid>, media_id: Uuid) -> Result<Uuid, DbErr> {
    entries
        .get(&media_id)
        .copied()
        .ok_or_else(|| missing("entry", media_id))
}
