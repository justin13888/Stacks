//! Which title of the catalog a linked server means. Only ids decide, through
//! `media_refs`: what they do not settle exactly is held, and never guessed.

use std::collections::HashSet;

use sea_orm::sea_query::Condition;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::{Title, TitleIds};
use crate::entity::enums::{HeldReason, MediaKind, RefProvider};
use crate::entity::{library_entry, media, media_ref};
use crate::media::{MediaId, Provider, catalog};

/// How far apart two providers may date the same episode, in days: they
/// count from different time zones.
const SAME_AIR_DATE: i64 = 1;

/// What a title's ids say.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Match {
    Title(Box<media::Model>),
    /// Exactly this title, which the catalog has yet to hold.
    Unseen(MediaId),
    Held(HeldReason),
}

/// The title `wanted` names, for `user_id`.
///
/// A show or movie may be in the catalog twice, from TMDB and from AniList,
/// and both be named. The one in the user's library is meant then, and TMDB's
/// when neither is.
pub(super) async fn find<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    wanted: &Title,
) -> Result<Match, DbErr> {
    let (kind, ids) = match wanted {
        Title::Movie { ids } => (MediaKind::Movie, ids),
        Title::Episode { show, .. } => (MediaKind::Show, show),
    };
    let named = named(db, kind, ids).await?;
    let (tmdb, anilist) = match candidates(&named, kind, ids) {
        Ok(found) => found,
        Err(reason) => return Ok(Match::Held(reason)),
    };
    let in_library = library_entry::Entity::find()
        .filter(library_entry::Column::UserId.eq(user_id))
        .filter(library_entry::Column::MediaId.is_in(named.iter().map(|(m, _)| m.id)))
        .all(db)
        .await?;
    let tracked = |live: bool| {
        [&tmdb, &anilist].into_iter().flatten().find(|c| {
            let Candidate::Row(m) = c else { return false };
            let mut entries = in_library.iter();
            entries.any(|e| e.media_id == m.id && (!live || e.deleted_at.is_none()))
        })
    };
    let chosen = tracked(true)
        .or_else(|| tracked(false))
        .or(tmdb.as_ref())
        .or(anilist.as_ref());
    let Some(chosen) = chosen else {
        return Ok(Match::Held(HeldReason::NoMatch));
    };
    let by_anilist = anilist.as_ref() == Some(chosen);
    Ok(match chosen {
        _ if !numbered_alike(db, chosen, by_anilist, wanted).await? => {
            Match::Held(HeldReason::Numbering)
        }
        Candidate::Row(row) => Match::Title(row.clone()),
        Candidate::Unseen(id) => Match::Unseen(id.clone()),
    })
}

#[derive(Debug, Clone, PartialEq)]
enum Candidate {
    Row(Box<media::Model>),
    Unseen(MediaId),
}

/// Every title one of the ids names, with its public id.
async fn named<C: ConnectionTrait>(
    db: &C,
    kind: MediaKind,
    ids: &TitleIds,
) -> Result<Vec<(media::Model, MediaId)>, DbErr> {
    let refs = [
        (RefProvider::Tmdb, ids.tmdb.map(|id| id.to_string())),
        (RefProvider::Anilist, ids.anilist.map(|id| id.to_string())),
        (RefProvider::Imdb, ids.imdb.clone()),
        (RefProvider::Tvdb, ids.tvdb.map(|id| id.to_string())),
    ];
    let mut any = Condition::any();
    for (provider, id) in refs {
        if let Some(id) = id {
            any = any.add(
                Condition::all()
                    .add(media_ref::Column::Provider.eq(provider))
                    .add(media_ref::Column::ExternalId.eq(id)),
            );
        }
    }
    if any.is_empty() {
        return Ok(Vec::new());
    }
    let found: HashSet<Uuid> = media_ref::Entity::find()
        .filter(media_ref::Column::Kind.eq(kind))
        .filter(any)
        .all(db)
        .await?
        .into_iter()
        .map(|r| r.media_id)
        .collect();
    let found: Vec<Uuid> = found.into_iter().collect();
    let mut public = catalog::primary_refs(db, &found).await?;
    let rows = media::Entity::find()
        .filter(media::Column::Id.is_in(found))
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|m| public.remove(&m.id).map(|id| (m, id)))
        .collect())
}

/// TMDB's title and AniList's, of those the ids name. Ids that disagree about
/// either name no title.
fn candidates(
    named: &[(media::Model, MediaId)],
    kind: MediaKind,
    ids: &TitleIds,
) -> Result<(Option<Candidate>, Option<Candidate>), HeldReason> {
    let of = |provider: Provider, given: Option<i32>| {
        let mut rows = named.iter().filter(|(_, id)| id.provider == provider);
        let given = given.map(|id| MediaId::new(provider, kind, id));
        match (rows.next(), rows.next()) {
            (_, Some(_)) => Err(HeldReason::SeveralMatches),
            (Some((_, id)), _) if given.as_ref().is_some_and(|given| given != id) => {
                Err(HeldReason::SeveralMatches)
            }
            (Some((row, _)), _) => Ok(Some(Candidate::Row(Box::new(row.clone())))),
            (None, _) => Ok(given.map(Candidate::Unseen)),
        }
    };
    Ok((
        of(Provider::Tmdb, ids.tmdb)?,
        of(Provider::AniList, ids.anilist)?,
    ))
}

/// Whether the catalog means the same episode by `wanted`'s numbers, as far as
/// it knows. An AniList title is one season, numbered as the first.
async fn numbered_alike<C: ConnectionTrait>(
    db: &C,
    chosen: &Candidate,
    by_anilist: bool,
    wanted: &Title,
) -> Result<bool, DbErr> {
    let Title::Episode {
        season,
        number,
        air_date,
        ..
    } = wanted
    else {
        return Ok(true);
    };
    if by_anilist && *season != 1 {
        return Ok(false);
    }
    let Candidate::Row(row) = chosen else {
        return Ok(true);
    };
    if by_anilist && row.episode_count.is_some_and(|count| *number > count) {
        return Ok(false);
    }
    let known = catalog::find_episode(db, row.id, *season, *number).await?;
    Ok(match (known.and_then(|e| e.air_date), air_date) {
        (Some(ours), Some(theirs)) => (ours - *theirs).num_days().abs() <= SAME_AIR_DATE,
        _ => true,
    })
}
