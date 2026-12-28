//! The events that matched no title exactly: looking at them again when more
//! is known, and what the user says they are.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use sea_orm::sea_query::Condition;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbErr, EntityTrait, ExprTrait, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, TransactionTrait,
};
use uuid::Uuid;

use super::matching::Renumbered;
use super::receive::{self, ReceiveError, Receiver};
use super::{Title, TitleIds, WatchChange, choices};
use crate::entity::enums::{BeamEventOutcome, HeldReason, MediaKind};
use crate::entity::{anime_choice, beam_event, beam_link, media, media_ref};

/// Which held events to look at again.
#[derive(Debug, Clone, Copy)]
pub enum Again {
    /// Those of a season of this TMDB show.
    Show(Uuid),
    /// One user's.
    User(Uuid),
    /// Those that wait, and those of anyone who made a choice.
    All,
}

/// Episodes of one season, or a movie, that a linked server says were watched,
/// unwatched or stopped in the middle and that match no title exactly.
#[derive(Debug, Clone, PartialEq)]
pub struct Unmatched {
    /// The event of the first of the episodes.
    pub id: Uuid,
    pub kind: MediaKind,
    /// What the server knows the title by.
    pub ids: TitleIds,
    /// The title one of the ids names here.
    pub name: Option<String>,
    pub season: Option<i32>,
    /// In order, each once. Empty for a movie.
    pub episodes: Vec<i32>,
    /// The administrator's names for the servers that sent it.
    pub servers: Vec<String>,
    pub reason: HeldReason,
    /// When the oldest of the changes was made.
    pub since: DateTime<Utc>,
}

/// Why a choice was not taken.
#[derive(Debug, thiserror::Error)]
pub enum ChoiceError {
    #[error("nothing unmatched has that id")]
    NotFound,
    #[error("a movie cannot be a show, nor a show a movie")]
    WrongKind,
    #[error("the title has no such episode")]
    NoSuchEpisode,
    #[error(transparent)]
    Receive(#[from] ReceiveError),
}

impl From<DbErr> for ChoiceError {
    fn from(e: DbErr) -> Self {
        Self::Receive(e.into())
    }
}

fn read(event: &beam_event::Model) -> Option<WatchChange> {
    let held = event.held.clone()?;
    serde_json::from_value(held)
        .inspect_err(
            |e| tracing::error!(event = %event.id, error = %e, "a held event does not read"),
        )
        .ok()
}

/// What the user has to decide, one for each season and movie.
pub async fn unmatched<C: ConnectionTrait>(db: &C, user_id: Uuid) -> Result<Vec<Unmatched>, DbErr> {
    let links: HashMap<Uuid, String> = beam_link::Entity::find()
        .filter(beam_link::Column::UserId.eq(user_id))
        .all(db)
        .await?
        .into_iter()
        .map(|link| (link.id, link.peer))
        .collect();
    let events = beam_event::Entity::find()
        .filter(beam_event::Column::LinkId.is_in(links.keys().copied()))
        .filter(beam_event::Column::Outcome.eq(BeamEventOutcome::Held))
        .filter(beam_event::Column::HeldReason.ne(HeldReason::Waiting))
        .order_by_asc(beam_event::Column::Id)
        .all(db)
        .await?;

    // One season under one id. Events without any id have nothing in common.
    type Key = (
        MediaKind,
        Option<(String, String)>,
        Option<Uuid>,
        Option<i32>,
    );
    // Its events, by episode.
    type Events = BTreeMap<(i32, Uuid), (beam_event::Model, TitleIds)>;
    let mut seasons: HashMap<Key, Events> = HashMap::new();
    for event in events {
        let Some(change) = read(&event) else { continue };
        let (kind, ids) = change.title.kind_and_ids();
        let named = ids.refs().into_iter().next();
        let named = named.map(|(provider, id)| (provider.to_string(), id));
        let alone = named.is_none().then_some(event.id);
        let (season, number) = match change.title {
            Title::Movie { .. } => (None, 0),
            Title::Episode { season, number, .. } => (Some(season), number),
        };
        seasons
            .entry((kind, named, alone, season))
            .or_default()
            .insert((number, event.id), (event, ids.clone()));
    }

    let mut out = Vec::with_capacity(seasons.len());
    for ((kind, _, _, season), events) in seasons {
        let Some((first, ids)) = events.values().next() else {
            continue;
        };
        let servers: BTreeSet<String> = events
            .values()
            .filter_map(|(event, _)| links.get(&event.link_id).cloned())
            .collect();
        let mut episodes: Vec<i32> = match season {
            Some(_) => events.keys().map(|(number, _)| *number).collect(),
            None => Vec::new(),
        };
        episodes.dedup();
        let oldest = events.values().map(|(event, _)| event.at).min();
        out.push(Unmatched {
            id: first.id,
            kind,
            name: name(db, kind, ids).await?,
            ids: ids.clone(),
            season,
            episodes,
            servers: servers.into_iter().collect(),
            reason: first.held_reason.unwrap_or(HeldReason::NoMatch),
            since: oldest.unwrap_or(first.at).to_utc(),
        });
    }
    Ok(out)
}

/// What the catalog calls the title that `ids` name, the first of them that
/// it knows.
async fn name<C: ConnectionTrait>(
    db: &C,
    kind: MediaKind,
    ids: &TitleIds,
) -> Result<Option<String>, DbErr> {
    for (provider, id) in ids.refs() {
        let named = media_ref::Entity::find()
            .filter(media_ref::Column::Kind.eq(kind))
            .filter(media_ref::Column::Provider.eq(provider))
            .filter(media_ref::Column::ExternalId.eq(id))
            .find_also_related(media::Entity)
            .one(db)
            .await?;
        // One that was never fetched is called by its id.
        if let Some((_, Some(title))) = named
            && title.fetched_at.is_some()
        {
            return Ok(Some(title.title));
        }
    }
    Ok(None)
}

impl Receiver {
    /// Look at held events again, oldest change first. One that still
    /// matches nothing stays held, and so does one that fails.
    pub async fn reconsider(&self, which: Again) -> Result<(), DbErr> {
        let of_users = |users: Condition| {
            beam_link::Entity::find()
                .select_only()
                .column(beam_link::Column::Id)
                .filter(users)
                .into_query()
        };
        let which = match which {
            Again::Show(media_id) => beam_event::Column::MediaId.eq(media_id),
            Again::User(id) => {
                let theirs = Condition::all().add(beam_link::Column::UserId.eq(id));
                beam_event::Column::LinkId.in_subquery(of_users(theirs))
            }
            Again::All => {
                let chose = anime_choice::Entity::find()
                    .select_only()
                    .column(anime_choice::Column::UserId)
                    .into_query();
                let theirs = Condition::all().add(beam_link::Column::UserId.in_subquery(chose));
                beam_event::Column::HeldReason
                    .eq(HeldReason::Waiting)
                    .or(beam_event::Column::LinkId.in_subquery(of_users(theirs)))
            }
        };
        let events = beam_event::Entity::find()
            .filter(beam_event::Column::Outcome.eq(BeamEventOutcome::Held))
            .filter(which)
            .order_by_asc(beam_event::Column::At)
            .order_by_asc(beam_event::Column::Id)
            .all(&self.db)
            .await?;
        for event in events {
            match self.again(&event).await {
                Ok(()) => {}
                Err(ReceiveError::Db(e)) => return Err(e),
                // A suspended account's wait until it is enabled again.
                Err(ReceiveError::Refused(_)) => {}
                Err(e) => {
                    tracing::error!(event = %event.id, error = %e, "a held event was not applied");
                }
            }
        }
        Ok(())
    }

    async fn again(&self, event: &beam_event::Model) -> Result<(), ReceiveError> {
        let Some(change) = read(event) else {
            return Ok(());
        };
        let link = beam_link::Entity::find_by_id(event.link_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| DbErr::RecordNotFound(format!("link {}", event.link_id)))?;
        let change = [change];
        let missing = self.fetch(link.user_id, &change).await?;
        let [change] = change;
        let txn = self.db.begin().await?;
        receive::lock_user(&txn, link.user_id).await?;
        if lock_held(&txn, event.id).await?.is_some() {
            receive::settle(&txn, &link, event.id, change, &missing).await?;
        }
        txn.commit().await?;
        Ok(())
    }

    /// Take the unmatched title `id` for `target`: its episode is `at` there,
    /// and the later ones of its season follow.
    pub async fn choose(
        &self,
        user_id: Uuid,
        id: Uuid,
        target: &media::Model,
        at: Option<(i32, i32)>,
    ) -> Result<(), ChoiceError> {
        self.decide(user_id, id, Some((target, at))).await
    }

    /// Leave the unmatched title `id` out, with the later episodes of its
    /// season.
    pub async fn dismiss(&self, user_id: Uuid, id: Uuid) -> Result<(), ChoiceError> {
        self.decide(user_id, id, None).await
    }

    async fn decide(
        &self,
        user_id: Uuid,
        id: Uuid,
        target: Option<(&media::Model, Renumbered)>,
    ) -> Result<(), ChoiceError> {
        let txn = self.db.begin().await?;
        receive::lock_user(&txn, user_id).await?;
        let event = lock_held(&txn, id)
            .await?
            .filter(|e| e.held_reason != Some(HeldReason::Waiting));
        let event = event.ok_or(ChoiceError::NotFound)?;
        let link = beam_link::Entity::find_by_id(event.link_id)
            .filter(beam_link::Column::UserId.eq(user_id))
            .one(&txn)
            .await?
            .ok_or(ChoiceError::NotFound)?;
        let mut change = read(&event).ok_or(ChoiceError::NotFound)?;
        // A movie has no episode, whatever was asked for.
        let target = target.map(|(media, at)| match media.kind {
            MediaKind::Movie => (media, None),
            MediaKind::Show => (media, Some(at.unwrap_or((1, 1)))),
        });
        if let Some((media, at)) = target {
            if !choices::same_kind(&change.title, media.kind) {
                return Err(ChoiceError::WrongKind);
            }
            if let Some((season, number)) = at
                && !choices::has_episode(&txn, media, season, number).await?
            {
                return Err(ChoiceError::NoSuchEpisode);
            }
        }
        let chosen = target.map(|(media, at)| (media.id, at));
        let remembered = choices::remember(&txn, user_id, &change.title, chosen).await?;
        if !remembered {
            // The server gave it no id, so it is this event's alone.
            match target {
                Some((media, at)) => {
                    change.title.renumber(at);
                    receive::apply(&txn, &link, event.id, &change, media).await?;
                }
                None => receive::ignore(&txn, event.id).await?,
            }
        }
        txn.commit().await?;
        // What this leaves behind, the refresh job takes up.
        self.reconsider(Again::User(user_id)).await?;
        Ok(())
    }
}

/// The event `id`, locked, if it is still held.
async fn lock_held(
    txn: &sea_orm::DatabaseTransaction,
    id: Uuid,
) -> Result<Option<beam_event::Model>, DbErr> {
    beam_event::Entity::find_by_id(id)
        .filter(beam_event::Column::Outcome.eq(BeamEventOutcome::Held))
        .lock_exclusive()
        .one(txn)
        .await
}
