//! Watch history shared with linked servers, against fake Beam servers that
//! apply what they are sent as the real one does. `api/tests/sync.rs` has the
//! wire: signatures, and what Beam reads and writes in JSON.

#[path = "streaming/anime.rs"]
mod anime;
#[path = "streaming/availability.rs"]
mod availability;
#[path = "streaming/choices.rs"]
mod choices;
mod common;
#[path = "streaming/limited.rs"]
mod limited;
#[path = "streaming/lists.rs"]
mod lists;
#[path = "streaming/matching.rs"]
mod matching;
#[path = "streaming/merging.rs"]
mod merging;
#[path = "streaming/receiving.rs"]
mod receiving;
#[path = "streaming/resuming.rs"]
mod resuming;
#[path = "streaming/sending.rs"]
mod sending;
#[path = "common/anime.rs"]
#[allow(dead_code)]
mod titles;
#[path = "streaming/two_rows.rs"]
mod two_rows;
#[path = "streaming/up_next.rs"]
mod up_next;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use availability::Shelved;
use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ConnectionTrait, EntityTrait};
use stacks_core::entity::enums::{MediaKind, PlaySource};
use stacks_core::entity::{beam_event, beam_link, media, play, user};
use stacks_core::jobs::{JobContext, JobRunner};
use stacks_core::library::{LibraryService, PlayBatch};
use stacks_core::media::provider::RetrySettings;
use stacks_core::media::{CameoProvider, ProviderSettings};
use stacks_core::peers::Peers;
use stacks_core::streaming::{
    Change, Playable, ReceiveError, Receiver, Sender, ServiceError, ServiceFuture, ServiceLink,
    StreamingService, Title, TitleIds, Wanted, WatchChange, WatchedState, watched_states,
};
use uuid::Uuid;

/// How the fake servers answer.
#[derive(Default)]
struct Behaviour {
    /// Every event they took, in order, with the link it came over.
    taken: Vec<(Uuid, WatchChange)>,
    /// The names of those that are down.
    down: HashSet<String>,
    /// Links they ended.
    ended: HashSet<Uuid>,
    /// Takes the batch and loses the answer, this many times.
    lost_answers: usize,
    /// Refuses a batch with a change to this movie.
    refuses: Option<i32>,
    /// How many requests they had.
    requests: usize,
    /// What the account behind each link can play.
    shelves: HashMap<Uuid, Vec<Shelved>>,
    /// The servers that take this long to say what can be played.
    slow: HashMap<String, Duration>,
    /// What they were asked for: the link, the titles, and whether with
    /// their episodes.
    asked: Vec<(Uuid, Vec<Wanted>, bool)>,
    /// How many such requests there are now, and were at most.
    under_way: usize,
    most_under_way: usize,
}

/// The Beam servers of the test, all behind one service.
#[derive(Clone, Default)]
struct Beams(Arc<Mutex<Behaviour>>);

impl Beams {
    fn with<T>(&self, f: impl FnOnce(&mut Behaviour) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }

    /// What `link`'s server took so far, a repeated event once, and forget it.
    fn take(&self, link: &beam_link::Model) -> Vec<WatchChange> {
        self.with(|b| {
            let (mine, rest) = std::mem::take(&mut b.taken)
                .into_iter()
                .partition(|(id, _)| *id == link.id);
            b.taken = rest;
            let mut seen = HashSet::new();
            let mine: Vec<(Uuid, WatchChange)> = mine;
            mine.into_iter()
                .map(|(_, change)| change)
                .filter(|change| seen.insert(change.id))
                .collect()
        })
    }
}

impl StreamingService for Beams {
    fn deliver<'a>(
        &'a self,
        link: &'a ServiceLink,
        changes: &'a [WatchChange],
    ) -> ServiceFuture<'a, ()> {
        Box::pin(async move {
            assert!((1..=100).contains(&changes.len()));
            self.with(|b| {
                b.requests += 1;
                if b.down.contains(&link.server) {
                    return Err(ServiceError::Later("down".into()));
                }
                if b.ended.contains(&link.id) {
                    return Err(ServiceError::Ended);
                }
                let refused = |c: &WatchChange| b.refuses.is_some() && movie_of(c) == b.refuses;
                if changes.iter().any(refused) {
                    return Err(ServiceError::Refused("422".into()));
                }
                b.taken.extend(changes.iter().map(|c| (link.id, c.clone())));
                if b.lost_answers > 0 {
                    b.lost_answers -= 1;
                    return Err(ServiceError::Later("timed out".into()));
                }
                Ok(())
            })
        })
    }

    fn availability<'a>(
        &'a self,
        link: &'a ServiceLink,
        titles: &'a [Wanted],
        episodes: bool,
    ) -> ServiceFuture<'a, Vec<Playable>> {
        Box::pin(self.play(link, titles, episodes))
    }

    fn end<'a>(&'a self, _: &'a ServiceLink) -> ServiceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn movie_of(change: &WatchChange) -> Option<i32> {
    match &change.title {
        Title::Movie { ids } => ids.tmdb,
        Title::Episode { .. } => None,
    }
}

/// One user, and the servers.
struct World {
    t: common::TestDb,
    ada: user::Model,
    beams: Beams,
    library: LibraryService,
    /// What the jobs find at TMDB and AniList: nothing, unless a test adds it.
    providers: titles::Providers,
}

async fn world() -> Option<World> {
    let t = common::TestDb::new().await?;
    Some(World {
        ada: common::user(&t.db).await,
        beams: Beams::default(),
        providers: titles::Providers::default(),
        library: LibraryService::new(t.db.clone()),
        t,
    })
}

#[macro_export]
macro_rules! streaming_world {
    () => {
        match $crate::world().await {
            Some(world) => world,
            None => return,
        }
    };
}

impl World {
    /// Link Ada to the server `name`. Its first merge has yet to begin.
    async fn link(&self, name: &str) -> beam_link::Model {
        beam_link::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(self.ada.id),
            peer: Set(name.to_owned()),
            beam_account_id: Set(self.ada.id.to_string()),
            beam_account_name: Set("ada".to_owned()),
            ..Default::default()
        }
        .insert(&self.t.db)
        .await
        .unwrap()
    }

    /// [`link`](Self::link), with the first merge over.
    async fn linked(&self, name: &str) -> beam_link::Model {
        let link = self.link(name).await;
        self.settle().await;
        self.beams.take(&link);
        link
    }

    fn receiver(&self) -> Receiver {
        // Nothing listens there: what the catalog lacks gets a placeholder.
        self.receiver_with("http://127.0.0.1:9")
    }

    fn receiver_with(&self, provider: &str) -> Receiver {
        let settings = ProviderSettings {
            retry: RetrySettings {
                max_retries: 0,
                base_delay: Duration::from_millis(1),
                max_delay: Duration::from_millis(1),
            },
            tmdb_base_url: Some(provider.to_owned()),
            anilist_base_url: Some(provider.to_owned()),
            ..ProviderSettings::default()
        };
        let metadata = CameoProvider::new("0123456789abcdef0123456789abcdef", &settings).unwrap();
        Receiver::new(self.t.db.clone(), Arc::new(metadata))
    }

    async fn receive(&self, link: &beam_link::Model, changes: &[WatchChange]) {
        self.receiver()
            .receive(link, changes.to_vec())
            .await
            .unwrap();
    }

    fn sender(&self) -> Sender {
        Sender::new(
            self.t.db.clone(),
            Arc::<Peers>::default(),
            Arc::new(self.beams.clone()),
        )
    }

    /// One pass of the sender, with every wait over.
    async fn send(&self) -> usize {
        self.sql("UPDATE beam_link_sync SET next_attempt_at = now()")
            .await;
        self.sender().pass().await.unwrap()
    }

    async fn run_jobs(&self) {
        let metadata = Arc::new(self.providers.clone());
        JobRunner::new(JobContext::new(self.t.db.clone(), metadata))
            .run_once()
            .await
            .unwrap();
    }

    /// Begin the merges that wait, run them, and deliver everything.
    async fn settle(&self) {
        self.send().await;
        self.run_jobs().await;
        while self.send().await > 0 {}
    }

    async fn sql(&self, sql: &str) {
        self.t.db.execute_unprepared(sql).await.unwrap();
    }

    async fn log(
        &self,
        media: &media::Model,
        batch: PlayBatch,
        at: Option<DateTime<Utc>>,
    ) -> Vec<play::Model> {
        let at = at.map(Into::into);
        self.library
            .log_plays(self.ada.id, media, batch, at, PlaySource::Manual, None)
            .await
            .unwrap()
    }

    /// The plays of a title, oldest first: `None` when it is not in the
    /// library.
    async fn plays(&self, media: &media::Model) -> Option<Vec<play::Model>> {
        let entry = self.library.entry(self.ada.id, media.id).await.unwrap()?;
        assert!(entry.deleted_at.is_none());
        Some(self.library.plays(self.ada.id, media.id).await.unwrap())
    }

    /// How many plays of a title count, and how many were undone.
    async fn tally(&self, media: &media::Model) -> (usize, usize) {
        let plays = self.plays(media).await.unwrap_or_default();
        let live = plays.iter().filter(|p| p.voided_at.is_none()).count();
        (live, plays.len() - live)
    }

    async fn events(&self) -> Vec<beam_event::Model> {
        beam_event::Entity::find().all(&self.t.db).await.unwrap()
    }

    async fn state(&self, title: Title) -> Option<WatchedState> {
        let states = watched_states(&self.t.db, self.ada.id, &[title]).await;
        states.unwrap().remove(0)
    }
}

/// `hours` ago, as the database stores it.
fn ago(hours: i64) -> DateTime<Utc> {
    (Utc::now() - TimeDelta::hours(hours)).trunc_subsecs(6)
}

fn tmdb(id: i32) -> TitleIds {
    TitleIds {
        tmdb: Some(id),
        ..TitleIds::default()
    }
}

fn movie(id: i32) -> Title {
    Title::Movie { ids: tmdb(id) }
}

fn episode(show: TitleIds, season: i32, number: i32) -> Title {
    Title::Episode {
        show,
        season,
        number,
        air_date: None,
    }
}

/// `title` watched to its end at `at`.
fn finished(title: Title, at: DateTime<Utc>) -> WatchChange {
    let change = Change::Play {
        watched_at: Some(at),
        by_hand: false,
        count: None,
    };
    changed(title, at, change)
}

fn unwatched(title: Title, at: DateTime<Utc>) -> WatchChange {
    changed(title, at, Change::Unwatched)
}

fn changed(title: Title, at: DateTime<Utc>, change: Change) -> WatchChange {
    WatchChange {
        id: Uuid::now_v7(),
        at,
        title,
        change,
    }
}

/// A title the provider had no time to describe.
async fn placeholder(world: &World, kind: MediaKind, id: i32) -> Option<media::Model> {
    let id = stacks_core::media::MediaId::new(stacks_core::media::Provider::Tmdb, kind, id);
    stacks_core::media::catalog::find_by_ref(&world.t.db, &id)
        .await
        .unwrap()
}
