//! The matched seasons, kept so that a play needs no provider to land.
//!
//! A season is asked for by [`wait_for`], and looked up by the
//! `metadata_refresh` job through [`check_season`]. Until the providers have
//! answered it is waiting, which is never the same as unmatched, and a
//! failure leaves what was known. A refresh of either title makes its seasons
//! due again, so an airing one keeps up.

use std::collections::HashMap;

use chrono::{TimeDelta, Utc};
use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr,
    EntityTrait, QueryFilter, QueryOrder, QuerySelect, Statement,
};
use uuid::Uuid;

use super::{Entries, Outcome, Part, SAME_AIR_DATE, SPECIALS, entries, place, titled};
use crate::entity::enums::{Category, HeldReason, MediaFormat, RefProvider};
use crate::entity::{anime_lookup, anime_season, media, media_ref};
use crate::media::anilist::AnimeEntry;
use crate::media::provider::{MetadataProvider, SeasonDetails};
use crate::media::{MediaId, MediaKind, MetadataError, MetadataErrorKind, Provider, catalog};

/// How long a season that does not list an episode is taken at its word.
const LISTED_FOR: TimeDelta = TimeDelta::hours(1);

/// How many seasons, and how many entries, one job looks up.
const MAX_DUE: u64 = 200;

/// Why a lookup did not finish. What was known stays.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

/// What is known of one episode of a TMDB season.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// Episode `number` of the AniList entry `entry`.
    Entry {
        entry: i32,
        number: i32,
    },
    Unplaced(HeldReason),
    /// The providers have yet to say.
    Waiting,
}

fn parts(row: &anime_season::Model) -> Vec<Part> {
    serde_json::from_value(row.parts.clone()).unwrap_or_else(|e| {
        tracing::error!(season = %row.id, error = %e, "a matched season does not read");
        Vec::new()
    })
}

/// The season of the TMDB show `media_id`, if it was ever asked for.
pub async fn season<C: ConnectionTrait>(
    db: &C,
    media_id: Uuid,
    season: i32,
    exact: Option<i32>,
) -> Result<Option<anime_season::Model>, DbErr> {
    let exact = match exact {
        Some(id) => anime_season::Column::Exact.eq(id),
        None => anime_season::Column::Exact.is_null(),
    };
    anime_season::Entity::find()
        .filter(anime_season::Column::MediaId.eq(media_id))
        .filter(anime_season::Column::Season.eq(season))
        .filter(exact)
        .one(db)
        .await
}

/// Where the season `row` has episode `number`. One it did not list may have
/// been added since, so it waits unless the providers were just asked.
pub fn locate(row: &anime_season::Model, number: i32) -> Known {
    let parts = parts(row);
    let part = parts.iter().find(|p| (p.first..=p.last).contains(&number));
    match part {
        Some(part) => match (part.entry_of(number), &part.outcome) {
            (Some((entry, number)), _) => Known::Entry { entry, number },
            (None, Outcome::Unplaced { reason }) => Known::Unplaced(*reason),
            (None, Outcome::Entry { .. }) => Known::Unplaced(HeldReason::Numbering),
        },
        None if row
            .checked_at
            .is_some_and(|at| at > Utc::now() - LISTED_FOR) =>
        {
            Known::Unplaced(HeldReason::Numbering)
        }
        None => Known::Waiting,
    }
}

/// Have the next refresh job look a season up. Returns whether that is news.
pub async fn wait_for<C: ConnectionTrait>(
    db: &C,
    media_id: Uuid,
    season: i32,
    exact: Option<i32>,
) -> Result<bool, DbErr> {
    let asked = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO anime_seasons (media_id, season, exact) VALUES ($1, $2, $3) \
             ON CONFLICT ON CONSTRAINT anime_seasons_season_key \
             DO UPDATE SET due = true WHERE NOT anime_seasons.due",
            [media_id.into(), season.into(), exact.into()],
        ))
        .await?;
    Ok(asked.rows_affected() > 0)
}

/// Have the seasons and lookups of a title that was just refreshed checked
/// again.
pub async fn refreshed<C: ConnectionTrait>(db: &C, media_id: Uuid) -> Result<(), DbErr> {
    anime_season::Entity::update_many()
        .col_expr(anime_season::Column::Due, Expr::value(true))
        .filter(anime_season::Column::MediaId.eq(media_id))
        .exec(db)
        .await?;
    anime_lookup::Entity::update_many()
        .col_expr(anime_lookup::Column::Due, Expr::value(true))
        .filter(anime_lookup::Column::MediaId.eq(media_id))
        .exec(db)
        .await?;
    Ok(())
}

/// The seasons to look up, those nothing is known of first.
pub async fn due_seasons<C: ConnectionTrait>(db: &C) -> Result<Vec<anime_season::Model>, DbErr> {
    anime_season::Entity::find()
        .filter(anime_season::Column::Due.eq(true))
        .order_by_desc(anime_season::Column::CheckedAt)
        .order_by_asc(anime_season::Column::Id)
        .limit(MAX_DUE)
        .all(db)
        .await
}

/// The AniList entries to look up, those nothing is known of first.
pub async fn due_lookups<C: ConnectionTrait>(db: &C) -> Result<Vec<anime_lookup::Model>, DbErr> {
    anime_lookup::Entity::find()
        .filter(anime_lookup::Column::Due.eq(true))
        .order_by_desc(anime_lookup::Column::CheckedAt)
        .order_by_asc(anime_lookup::Column::MediaId)
        .limit(MAX_DUE)
        .all(db)
        .await
}

/// `call`'s answer, or `None` when the provider has no such thing.
fn if_there<T>(answer: Result<T, MetadataError>) -> Result<Option<T>, MetadataError> {
    match answer {
        Ok(found) => Ok(Some(found)),
        Err(e) if matches!(e.kind, MetadataErrorKind::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Match the season `row` as the providers have it now.
pub async fn check_season(
    db: &DatabaseConnection,
    provider: &dyn MetadataProvider,
    row: &anime_season::Model,
) -> Result<(), CheckError> {
    let (found, parts) = matched(db, provider, row).await?;
    let mut considered: Vec<i32> = found.all.iter().map(|e| e.id).chain(row.exact).collect();
    considered.sort_unstable();
    considered.dedup();
    let parts = serde_json::to_value(parts).map_err(|e| DbErr::Json(e.to_string()))?;
    anime_season::ActiveModel {
        id: Unchanged(row.id),
        parts: Set(parts),
        entries: Set(considered),
        checked_at: Set(Some(crate::db::now())),
        due: Set(false),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(())
}

async fn matched(
    db: &DatabaseConnection,
    provider: &dyn MetadataProvider,
    row: &anime_season::Model,
) -> Result<(Entries, Vec<Part>), CheckError> {
    let nothing = || (Entries::default(), Vec::new());
    let public = catalog::primary_refs(db, &[row.media_id]).await?;
    let stored = media::Entity::find_by_id(row.media_id).one(db).await?;
    let (Some(show), Some(stored)) = (public.get(&row.media_id), stored) else {
        return Ok(nothing());
    };
    let Some(stored) = fetched(db, provider, show, stored).await? else {
        return Ok(nothing());
    };
    let Ok(number) = u32::try_from(row.season) else {
        return Ok(nothing());
    };
    if stored.category != Category::Anime || show.provider != Provider::Tmdb {
        return Ok(nothing());
    }
    let Some(listed) = if_there(provider.season(show, number).await)? else {
        return Ok(nothing());
    };
    let SeasonDetails {
        season, episodes, ..
    } = &listed;
    catalog::upsert_season_episodes(db, stored.id, season, episodes).await?;
    let exact = match row.exact {
        Some(id) => Some(id),
        None => linked_entry(db, stored.id).await?,
    };
    let found = entries(provider, &names(&stored), exact).await?;
    let parts = place(row.season, &listed.episodes, &found, Utc::now());
    Ok((found, parts))
}

/// The catalog row of a title whose details were read, now if not before.
/// `None` when the provider does not have it.
async fn fetched(
    db: &DatabaseConnection,
    provider: &dyn MetadataProvider,
    id: &MediaId,
    stored: media::Model,
) -> Result<Option<media::Model>, CheckError> {
    if stored.fetched_at.is_some() {
        return Ok(Some(stored));
    }
    let Some(title) = if_there(provider.details(id).await)? else {
        return Ok(None);
    };
    let stored = catalog::upsert_snapshot(db, &title.snapshot).await?;
    catalog::upsert_seasons(db, stored.id, &title.seasons).await?;
    Ok(Some(stored))
}

/// Every name the catalog has for a title.
fn names(title: &media::Model) -> Vec<String> {
    let mut names = vec![title.title.clone()];
    names.extend(title.original_title.clone());
    names.extend(title.romaji_title.clone());
    names
}

/// The AniList id a provider linked to a TMDB title.
async fn linked_entry(db: &DatabaseConnection, media_id: Uuid) -> Result<Option<i32>, DbErr> {
    let linked = media_ref::Entity::find()
        .filter(media_ref::Column::MediaId.eq(media_id))
        .filter(media_ref::Column::Provider.eq(RefProvider::Anilist))
        .one(db)
        .await?;
    Ok(linked.and_then(|r| r.external_id.parse().ok()))
}

/// Look for the TMDB show and season that hold an AniList entry, and match
/// that season. The rules are the same: its show is searched for by the title
/// of the first entry, its season is the one airing when it began, and both
/// have to be the only one. Returns the show, if there is one.
pub async fn check_lookup(
    db: &DatabaseConnection,
    provider: &dyn MetadataProvider,
    row: &anime_lookup::Model,
) -> Result<Option<Uuid>, CheckError> {
    let holding = holding(db, provider, row.media_id).await?;
    if let Some((show, season)) = holding {
        wait_for(db, show, season, None).await?;
        if let Some(season) = self::season(db, show, season, None).await? {
            check_season(db, provider, &season).await?;
        }
    }
    anime_lookup::ActiveModel {
        media_id: Unchanged(row.media_id),
        checked_at: Set(Some(crate::db::now())),
        due: Set(false),
        ..Default::default()
    }
    .update(db)
    .await?;
    Ok(holding.map(|(show, _)| show))
}

async fn holding(
    db: &DatabaseConnection,
    provider: &dyn MetadataProvider,
    media_id: Uuid,
) -> Result<Option<(Uuid, i32)>, CheckError> {
    let public = catalog::primary_refs(db, &[media_id]).await?;
    let Some(id) = public
        .get(&media_id)
        .filter(|id| id.provider == Provider::AniList)
    else {
        return Ok(None);
    };
    let found = entries(provider, &[], Some(id.numeric)).await?;
    let started = |e: &AnimeEntry| e.run.map(|(from, _)| from);
    let entry = found.all.iter().find(|e| e.id == id.numeric);
    let Some((entry, start)) = entry.and_then(|e| Some((e, started(e)?))) else {
        return Ok(None);
    };
    let shows = |e: &&AnimeEntry| e.format != Some(MediaFormat::Movie) && started(e).is_some();
    let Some(first) = found.all.iter().filter(shows).min_by_key(|e| started(e)) else {
        return Ok(None);
    };
    let [show] = titled(provider, Provider::Tmdb, &first.titles).await?[..] else {
        return Ok(None);
    };
    let show = MediaId::new(Provider::Tmdb, MediaKind::Show, show);
    let Some(title) = if_there(provider.details(&show).await)? else {
        return Ok(None);
    };
    let special = matches!(entry.format, Some(MediaFormat::Special | MediaFormat::Ova));
    let latest = start
        .checked_add_days(chrono::Days::new(SAME_AIR_DATE))
        .unwrap_or(start);
    let regular = title.seasons.iter().filter_map(|s| {
        let number = i32::try_from(s.season_number).ok()?;
        let began: chrono::NaiveDate = s.air_date.as_deref()?.parse().ok()?;
        (number != SPECIALS && began <= latest).then_some((began, number))
    });
    let season = if special {
        Some(SPECIALS)
    } else {
        regular.max().map(|(_, number)| number)
    };
    let Some(season) = season else {
        return Ok(None);
    };
    let stored = catalog::upsert_snapshot(db, &title.snapshot).await?;
    catalog::upsert_seasons(db, stored.id, &title.seasons).await?;
    Ok(Some((stored.id, season)))
}

/// A TMDB show with one of its seasons' numbers for an AniList entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub media_id: Uuid,
    pub season: i32,
    parts: Vec<Part>,
    entry: i32,
}

impl Held {
    /// The season's number for the entry's episode `number`.
    pub fn number_of(&self, number: i32) -> Option<i32> {
        let mut parts = self.parts.iter();
        parts.find_map(|p| p.number_of(self.entry, number))
    }

    /// The entry's number for the season's episode `number`.
    pub fn episode_of(&self, number: i32) -> Option<i32> {
        let mut parts = self.parts.iter().filter_map(|p| p.entry_of(number));
        parts.find_map(|(entry, number)| (entry == self.entry).then_some(number))
    }
}

/// The one TMDB season that holds each of the AniList `entries`, for those
/// that one does.
pub async fn held_by<C: ConnectionTrait>(
    db: &C,
    entries: &[i32],
) -> Result<HashMap<i32, Held>, DbErr> {
    if entries.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = anime_season::Entity::find()
        .from_raw_sql(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT DISTINCT ON (s.id) s.* FROM unnest($1::integer[]) AS e (entry) \
             JOIN anime_seasons s ON s.exact IS NULL \
              AND s.parts @> jsonb_build_array(jsonb_build_object('entry', e.entry))",
            [entries.to_vec().into()],
        ))
        .all(db)
        .await?;
    let seasons: Vec<_> = rows.iter().map(|row| (row, parts(row))).collect();
    let held = entries.iter().filter_map(|&entry| {
        let holds = |p: &Part| matches!(p.outcome, Outcome::Entry { entry: of, .. } if of == entry);
        let mut holding = seasons.iter().filter(|(_, parts)| parts.iter().any(holds));
        let (Some((row, parts)), None) = (holding.next(), holding.next()) else {
            return None;
        };
        let held = Held {
            media_id: row.media_id,
            season: row.season,
            parts: parts.clone(),
            entry,
        };
        Some((entry, held))
    });
    Ok(held.collect())
}
