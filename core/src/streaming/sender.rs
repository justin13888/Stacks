//! Delivering the outbox: each link's changes in order, however long its
//! server is down.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::{Expr, OnConflict, SimpleExpr};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr,
    EntityTrait, FromQueryResult, IntoActiveModel, QueryFilter, QueryOrder, QuerySelect, Statement,
    TransactionTrait,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    Change, ServiceError, ServiceLink, StreamingService, Title, TitleIds, WatchChange, numbering,
};
use crate::entity::enums::{JobType, RefProvider, WatchChangeKind};
use crate::entity::{beam_outbox, episode, media_ref};
use crate::jobs::handlers::link_merge::{LinkMergePayload, MAX_ATTEMPTS};
use crate::jobs::repo::build_job;
use crate::jobs::runner::backoff_for;
use crate::library::ResumePoint;
use crate::links::Links;
use crate::media::catalog;
use crate::peers::Peers;

/// How often the server looks for changes to deliver.
pub const SEND_INTERVAL: Duration = Duration::from_secs(5);

/// How many changes go in one request.
const BATCH: u64 = 100;

/// How many requests a link gets before the others have their turn.
const REQUESTS: usize = 10;

/// How many servers' links are served at once.
const LINKS: usize = 8;

/// For how long a link belongs to who claimed it, in seconds. Renewed before
/// each request, which takes less.
const LEASE_SECS: i64 = 120;

/// How long after one resume position of a title a link is sent the next, in
/// seconds.
const POSITION_EVERY_SECS: i64 = 30;

/// Sends what the outbox holds to the linked servers.
pub struct Sender {
    db: DatabaseConnection,
    service: Arc<dyn StreamingService>,
    links: Links,
}

/// A link this process is to serve, until its lease runs out.
#[derive(Debug, Clone, FromQueryResult)]
struct Claimed {
    link_id: Uuid,
    peer: String,
    attempts: i32,
}

impl Sender {
    pub fn new(
        db: DatabaseConnection,
        peers: Arc<Peers>,
        service: Arc<dyn StreamingService>,
    ) -> Self {
        Self {
            links: Links::new(db.clone(), peers),
            db,
            service,
        }
    }

    /// Make a [`pass`](Self::pass) every `interval` until `stop` is cancelled.
    /// A request in flight is abandoned then, and repeated after a restart.
    pub async fn run(self, interval: Duration, stop: CancellationToken) {
        loop {
            tokio::select! {
                passed = self.pass() => if let Err(e) = passed {
                    tracing::error!(error = %e, "delivery to linked servers failed");
                },
                () = stop.cancelled() => break,
            }
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = stop.cancelled() => break,
            }
        }
        tracing::info!("delivery to linked servers stopped");
    }

    /// Start the first merge of the links that are new, and serve every link
    /// that is due. Returns how many changes were delivered.
    pub async fn pass(&self) -> Result<usize, DbErr> {
        self.start_merges().await?;
        self.drop_ended().await?;
        let served: Vec<_> = futures::stream::iter(self.claim().await?)
            .map(|link| async move {
                let served = self.serve(&link).await;
                if let Err(e) = &served {
                    tracing::error!(peer = %link.peer, link = %link.link_id, error = %e,
                        "a link was not served");
                }
                served.unwrap_or_default()
            })
            .buffer_unordered(LINKS)
            .collect()
            .await;
        Ok(served.into_iter().sum())
    }

    async fn start_merges(&self) -> Result<(), DbErr> {
        #[derive(FromQueryResult)]
        struct New {
            link_id: Uuid,
        }
        let txn = self.db.begin().await?;
        let new = New::find_by_statement(Statement::from_string(
            DbBackend::Postgres,
            r#"
            INSERT INTO beam_link_sync (link_id)
            SELECT l.id FROM beam_links l
            WHERE l.state = 'active'
              AND NOT EXISTS (SELECT 1 FROM beam_link_sync s WHERE s.link_id = l.id)
            ON CONFLICT DO NOTHING
            RETURNING link_id
            "#,
        ))
        .all(&txn)
        .await?;
        for New { link_id: link } in new {
            let payload = serde_json::to_value(LinkMergePayload { link })
                .map_err(|e| DbErr::Json(e.to_string()))?;
            let job = build_job(JobType::LinkMerge, Some(payload), MAX_ATTEMPTS);
            sea_orm::ActiveModelTrait::insert(job, &txn).await?;
        }
        txn.commit().await
    }

    /// What an ended link had yet to deliver goes nowhere, and a delivered
    /// position need not be remembered for longer than it holds up the next.
    async fn drop_ended(&self) -> Result<(), DbErr> {
        self.db
            .execute_unprepared(&format!(
                "DELETE FROM beam_outbox \
                 WHERE sent_at <= now() - make_interval(secs => {POSITION_EVERY_SECS})"
            ))
            .await?;
        self.db
            .execute_unprepared(
                "DELETE FROM beam_outbox o USING beam_links l \
                 WHERE l.id = o.link_id AND l.state = 'ended'",
            )
            .await?;
        Ok(())
    }

    /// Lease every link that is due and has something to deliver. The links
    /// of a disabled account wait until it is enabled.
    async fn claim(&self) -> Result<Vec<Claimed>, DbErr> {
        Claimed::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
            UPDATE beam_link_sync s
            SET next_attempt_at = now() + make_interval(secs => $1)
            FROM beam_links l
            WHERE l.id = s.link_id AND s.link_id IN (
                SELECT d.link_id
                FROM beam_link_sync d
                JOIN beam_links dl ON dl.id = d.link_id AND dl.state = 'active'
                JOIN users u ON u.id = dl.user_id AND u.deactivated_at IS NULL
                WHERE d.next_attempt_at <= now()
                  AND EXISTS (SELECT 1 FROM beam_outbox o
                              WHERE o.link_id = d.link_id AND o.sent_at IS NULL)
                FOR UPDATE OF d SKIP LOCKED)
            RETURNING s.link_id, l.peer, s.attempts
            "#,
            [(LEASE_SECS as f64).into()],
        ))
        .all(&self.db)
        .await
    }

    /// Record how a link stands: `attempts` failures in a row, and due again
    /// in `secs`.
    async fn due_in(&self, link_id: Uuid, attempts: i32, secs: i64) -> Result<(), DbErr> {
        self.db
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE beam_link_sync SET attempts = $2, \
                 next_attempt_at = now() + make_interval(secs => $3) WHERE link_id = $1",
                [link_id.into(), attempts.into(), (secs as f64).into()],
            ))
            .await?;
        Ok(())
    }

    /// Deliver a claimed link's changes until none is left or one has to
    /// wait. Those of an anime whose season has yet to be found stay behind,
    /// and so does a position that comes too soon after the last of its title.
    /// Returns how many were delivered.
    async fn serve(&self, link: &Claimed) -> Result<usize, DbErr> {
        let to = ServiceLink {
            id: link.link_id,
            server: link.peer.clone(),
        };
        let mut attempts = link.attempts;
        let mut delivered = 0;
        for _ in 0..REQUESTS {
            numbering::look_up(&self.db, to.id).await?;
            let rows = beam_outbox::Entity::find()
                .filter(beam_outbox::Column::LinkId.eq(to.id))
                .filter(beam_outbox::Column::MediaId.not_in_subquery(numbering::waiting()))
                .filter(beam_outbox::Column::SentAt.is_null())
                .filter(due())
                .order_by_asc(beam_outbox::Column::Seq)
                .limit(BATCH)
                .all(&self.db)
                .await?;
            if rows.is_empty() {
                break;
            }
            let changes = changes(&self.db, &rows).await?;
            self.due_in(to.id, attempts, LEASE_SECS).await?;
            let sent = match self.service.deliver(&to, &changes).await {
                Ok(()) => {
                    self.delivered(&rows).await?;
                    Ok(rows.len())
                }
                Err(ServiceError::Refused(_)) => {
                    self.one_by_one(&to, attempts, &rows, &changes).await?
                }
                Err(e) => Err(e),
            };
            match sent {
                Ok(n) => {
                    delivered += n;
                    attempts = 0;
                }
                Err(e) => {
                    self.failed(link, attempts, &e).await?;
                    return Ok(delivered);
                }
            }
        }
        self.due_in(to.id, 0, 0).await?;
        Ok(delivered)
    }

    /// Find the change that makes a server refuse a batch, and drop it: it
    /// would be refused every time.
    async fn one_by_one(
        &self,
        to: &ServiceLink,
        attempts: i32,
        rows: &[beam_outbox::Model],
        changes: &[WatchChange],
    ) -> Result<Result<usize, ServiceError>, DbErr> {
        let mut delivered = 0;
        for (row, change) in rows.iter().zip(changes) {
            self.due_in(to.id, attempts, LEASE_SECS).await?;
            match self.service.deliver(to, std::slice::from_ref(change)).await {
                Ok(()) => delivered += 1,
                Err(ServiceError::Refused(reason)) => {
                    tracing::error!(peer = %to.server, link = %to.id, event = %row.id, %reason,
                        "dropped a change the Beam server refuses");
                }
                Err(e) => return Ok(Err(e)),
            }
            self.delivered(std::slice::from_ref(row)).await?;
        }
        Ok(Ok(delivered))
    }

    /// Forget changes that need no more sending. Of a position, when it was
    /// sent is kept, even if a newer one took its place in the meantime.
    async fn delivered(&self, rows: &[beam_outbox::Model]) -> Result<(), DbErr> {
        let (positions, others): (Vec<_>, Vec<_>) = rows
            .iter()
            .partition(|row| row.kind == WatchChangeKind::Progress);
        if !positions.is_empty() {
            let sent = positions.into_iter().map(|row| beam_outbox::ActiveModel {
                seq: NotSet,
                sent_at: Set(Some(crate::db::now())),
                ..row.clone().into_active_model().reset_all()
            });
            let kept = OnConflict::column(beam_outbox::Column::Id)
                .update_column(beam_outbox::Column::SentAt)
                .to_owned();
            beam_outbox::Entity::insert_many(sent)
                .on_conflict(kept)
                .exec_without_returning(&self.db)
                .await?;
        }
        let ids = others.into_iter().map(|row| row.id);
        beam_outbox::Entity::delete_many()
            .filter(beam_outbox::Column::Id.is_in(ids))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    async fn failed(&self, link: &Claimed, attempts: i32, e: &ServiceError) -> Result<(), DbErr> {
        if *e == ServiceError::Ended {
            return self.links.end_by_peer(&link.peer, link.link_id).await;
        }
        let attempts = attempts.saturating_add(1);
        let retry_in = backoff_for(attempts);
        tracing::warn!(peer = %link.peer, link = %link.link_id, attempts, retry_in, error = %e,
            "changes wait for a Beam server");
        self.due_in(link.link_id, attempts, retry_in).await
    }
}

/// Whether a change may go now: not a position so soon after the last one of
/// its title.
fn due() -> SimpleExpr {
    Expr::cust(format!(
        "(beam_outbox.kind <> 'progress' OR NOT EXISTS (\
            SELECT 1 FROM beam_outbox p \
            WHERE p.link_id = beam_outbox.link_id AND p.media_id = beam_outbox.media_id \
              AND p.episode_id IS NOT DISTINCT FROM beam_outbox.episode_id \
              AND p.sent_at > now() - make_interval(secs => {POSITION_EVERY_SECS})))"
    ))
}

/// The queued rows as a service is told of them, with every id their titles
/// have. The episodes of an AniList entry that one TMDB season holds go as
/// that season's.
async fn changes<C: ConnectionTrait>(
    db: &C,
    rows: &[beam_outbox::Model],
) -> Result<Vec<WatchChange>, DbErr> {
    let mut titles: HashMap<Uuid, TitleIds> = HashMap::new();
    let refs = media_ref::Entity::find()
        .filter(media_ref::Column::MediaId.is_in(rows.iter().map(|r| r.media_id)))
        .all(db)
        .await?;
    for r in refs {
        let ids = titles.entry(r.media_id).or_default();
        match r.provider {
            RefProvider::Tmdb => ids.tmdb = r.external_id.parse().ok(),
            RefProvider::Anilist => ids.anilist = r.external_id.parse().ok(),
            RefProvider::Imdb => ids.imdb = Some(r.external_id),
            RefProvider::Tvdb => ids.tvdb = r.external_id.parse().ok(),
            RefProvider::Mal => {}
        }
    }
    let seasons = numbering::seasons_of(db, &titles).await?;
    let episodes: Vec<Uuid> = rows.iter().filter_map(|r| r.episode_id).collect();
    let numbers = catalog::episode_numbers(db, &episodes).await?;
    let aired: HashMap<Uuid, _> = episode::Entity::find()
        .filter(episode::Column::Id.is_in(episodes))
        .all(db)
        .await?
        .into_iter()
        .map(|e| (e.id, e.air_date))
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let ids = titles.get(&row.media_id).cloned().unwrap_or_default();
        let title = match row.episode_id {
            None => Title::Movie { ids },
            Some(id) => {
                let (season, number) = numbers
                    .get(&id)
                    .copied()
                    .ok_or_else(|| DbErr::RecordNotFound(format!("episode {id}")))?;
                let held = seasons.get(&row.media_id).and_then(|(held, show)| {
                    let at = held.number_of(number).filter(|_| season == 1)?;
                    Some((held, show.clone(), at))
                });
                match held {
                    Some((held, show, number)) => {
                        let there =
                            catalog::find_episode(db, held.media_id, held.season, number).await?;
                        Title::Episode {
                            show,
                            season: held.season,
                            number,
                            air_date: there.and_then(|e| e.air_date),
                        }
                    }
                    None => Title::Episode {
                        show: ids,
                        season,
                        number,
                        air_date: aired.get(&id).copied().flatten(),
                    },
                }
            }
        };
        let change = match row.kind {
            WatchChangeKind::Play => Change::Play {
                watched_at: row.watched_at.map(|at| at.to_utc()),
                by_hand: row.by_hand,
                count: row.play_count,
            },
            WatchChangeKind::Unwatched => Change::Unwatched,
            WatchChangeKind::Progress => Change::Progress {
                position: row.position_ms.map(|position_ms| ResumePoint {
                    position_ms,
                    duration_ms: row.duration_ms,
                }),
            },
        };
        out.push(WatchChange {
            id: row.id,
            at: row.at.to_utc(),
            title,
            change,
        });
    }
    Ok(out)
}
