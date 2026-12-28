//! Which title of the catalog a linked server means. What the user chose for
//! it decides, and otherwise only ids do, through `media_refs`. The episodes
//! of an anime are placed as [`anime_match`](crate::media::anime_match) has
//! them. What none of these settles exactly is held, and never guessed.

use std::collections::HashSet;

use sea_orm::sea_query::Condition;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::choices::{self, Decided};
use super::{Title, TitleIds};
use crate::entity::enums::{Category, HeldReason, MediaKind};
use crate::entity::{library_entry, media, media_ref};
use crate::library::positions::Place;
use crate::library::repo;
use crate::media::anime_match::SAME_AIR_DATE;
use crate::media::anime_match::store::{self, Known};
use crate::media::{MediaId, Provider, catalog};

/// An episode's season and number in the title it was matched to, when they
/// are not the ones it was sent with.
pub(super) type Renumbered = Option<(i32, i32)>;

/// What a title's ids say.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Match {
    Title(Box<media::Model>, Renumbered),
    /// Exactly this title, which the catalog has yet to hold.
    Unseen(MediaId),
    /// The season of this show has yet to be looked up.
    Waiting(Season),
    /// With the TMDB show whose season says so, if one does.
    Held(HeldReason, Option<Uuid>),
    /// The user said to leave it out.
    Dismissed,
}

/// A TMDB season, as [`store::season`] takes it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Season {
    pub media_id: Uuid,
    pub season: i32,
    pub exact: Option<i32>,
}

/// The title `wanted` names, for `user_id`.
///
/// A show or movie may be in the catalog twice, from TMDB and from AniList.
/// The one in the user's library is meant then. When neither is, an anime
/// episode goes to its AniList entry and everything else to TMDB's title.
pub(super) async fn find<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    wanted: &Title,
) -> Result<Match, DbErr> {
    match choices::decided(db, user_id, wanted).await? {
        Some(Decided::Title(media, at)) => return Ok(Match::Title(media, at)),
        Some(Decided::Dismissed) => return Ok(Match::Dismissed),
        None => {}
    }
    let (kind, ids) = wanted.kind_and_ids();
    let named = named(db, kind, ids).await?;
    let (tmdb, anilist) = match candidates(&named, kind, ids) {
        Ok(found) => found,
        Err(reason) => return Ok(Match::Held(reason, None)),
    };
    // Only the show's own seasons say which AniList entry has an episode, so the
    // show is stored before the library is asked.
    if let (Some(Candidate::Unseen(show)), Title::Episode { .. }) = (&tmdb, wanted) {
        return Ok(Match::Unseen(show.clone()));
    }
    let in_library = library_entry::Entity::find()
        .filter(library_entry::Column::UserId.eq(user_id))
        .filter(library_entry::Column::MediaId.is_in(named.iter().map(|(m, _)| m.id)))
        .all(db)
        .await?;
    if let (Some(Candidate::Row(show)), Title::Episode { season, number, .. }) = (&tmdb, wanted) {
        let tracked = |e: &library_entry::Model| e.media_id == show.id && e.deleted_at.is_none();
        let season = Season {
            media_id: show.id,
            season: *season,
            exact: ids.anilist,
        };
        if !in_library.iter().any(tracked)
            && let Some(found) = anime(db, user_id, show, season, *number, wanted).await?
        {
            return Ok(found);
        }
    }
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
        return Ok(Match::Held(HeldReason::NoMatch, None));
    };
    let by_anilist = anilist.as_ref() == Some(chosen);
    Ok(match chosen {
        _ if !numbered_alike(db, chosen, by_anilist, wanted).await? => {
            Match::Held(HeldReason::Numbering, None)
        }
        Candidate::Row(row) => Match::Title(row.clone(), None),
        Candidate::Unseen(id) => Match::Unseen(id.clone()),
    })
}

/// Where else the catalog has what `wanted` names, besides the title `found`:
/// under TMDB's title or AniList's, as [`find`] went to whichever of them was
/// in the library at the time. Only episodes the catalog holds are listed.
pub(super) async fn others<C: ConnectionTrait>(
    db: &C,
    wanted: &Title,
    found: Uuid,
) -> Result<Vec<Place>, DbErr> {
    let (kind, ids) = wanted.kind_and_ids();
    let Ok((tmdb, anilist)) = candidates(&named(db, kind, ids).await?, kind, ids) else {
        return Ok(Vec::new());
    };
    let Title::Episode { season, number, .. } = wanted else {
        let rows = [tmdb, anilist].into_iter().flatten();
        return Ok(rows
            .filter_map(|c| match c {
                Candidate::Row(m) if m.id != found => Some((m.id, None)),
                _ => None,
            })
            .collect());
    };
    let mut numbered = Vec::new();
    // The numbers of an anime's show are not those of its entries.
    let mut entry_alike = true;
    if let Some(Candidate::Row(show)) = &tmdb {
        entry_alike = show.fetched_at.is_some() && show.category != Category::Anime;
        if numbered_alike(db, &Candidate::Row(show.clone()), false, wanted).await? {
            numbered.push((show.id, *season, *number));
            let known = store::season(db, show.id, *season, ids.anilist).await?;
            if let Some(Known::Entry { entry, number }) =
                known.map(|known| store::locate(&known, *number))
            {
                let id = MediaId::new(Provider::AniList, MediaKind::Show, entry);
                let entry = catalog::find_by_ref(db, &id).await?;
                numbered.extend(entry.map(|entry| (entry.id, 1, number)));
            }
        }
    }
    if let Some(Candidate::Row(entry)) = &anilist
        && entry_alike
        && numbered_alike(db, &Candidate::Row(entry.clone()), true, wanted).await?
    {
        numbered.push((entry.id, *season, *number));
    }
    let mut places = Vec::new();
    for (media_id, season, number) in numbered {
        if media_id != found
            && let Some(episode) = catalog::find_episode(db, media_id, season, number).await?
        {
            places.push((media_id, Some(episode.id)));
        }
    }
    Ok(places)
}

/// Where episode `number` of the TMDB `show` goes when the user does not track
/// that show: `None` to go by the ids alone, as for anything but an anime.
async fn anime<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    show: &media::Model,
    season: Season,
    number: i32,
    wanted: &Title,
) -> Result<Option<Match>, DbErr> {
    let known = store::season(db, show.id, season.season, season.exact).await?;
    if show.fetched_at.is_none() {
        // What it is decides where it goes. A provider that was asked and has
        // told nothing does not have it.
        return Ok(Some(match known.is_some_and(|s| s.checked_at.is_some()) {
            true => Match::Held(HeldReason::NoMatch, Some(show.id)),
            false => Match::Waiting(season),
        }));
    }
    if show.category != Category::Anime {
        return Ok(None);
    }
    let row = Candidate::Row(Box::new(show.clone()));
    if !numbered_alike(db, &row, false, wanted).await? {
        return Ok(Some(Match::Held(HeldReason::Numbering, Some(show.id))));
    }
    let Some(known) = known else {
        return Ok(Some(Match::Waiting(season)));
    };
    // One the user tracks never gets here.
    let deleted = repo::find_entry(db, user_id, show.id).await?.is_some();
    Ok(Some(match store::locate(&known, number) {
        Known::Waiting => Match::Waiting(season),
        Known::Entry { entry, number } => {
            let id = MediaId::new(Provider::AniList, MediaKind::Show, entry);
            let entry = catalog::find_by_ref(db, &id).await?;
            let tracked = match &entry {
                Some(entry) => repo::find_entry(db, user_id, entry.id).await?.is_some(),
                None => false,
            };
            match entry {
                // One title of the catalog has both ids, numbered as TMDB does.
                Some(entry) if entry.id == show.id => Match::Title(Box::new(entry), None),
                // The show the user deleted stays deleted under any name.
                _ if deleted && !tracked => Match::Title(Box::new(show.clone()), None),
                Some(entry) => Match::Title(Box::new(entry), Some((1, number))),
                None => Match::Unseen(id),
            }
        }
        // The user tracks this show by its AniList entries, so which one it
        // is has to be known. Otherwise TMDB's show takes the play.
        Known::Unplaced(reason) if tracks_any(db, user_id, &known.entries).await? => {
            Match::Held(reason, Some(show.id))
        }
        Known::Unplaced(_) => Match::Title(Box::new(show.clone()), None),
    }))
}

/// Whether one of the AniList `entries` is in the user's library, or was
/// deleted from it.
async fn tracks_any<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    entries: &[i32],
) -> Result<bool, DbErr> {
    let ids: Vec<MediaId> = entries
        .iter()
        .map(|id| MediaId::new(Provider::AniList, MediaKind::Show, *id))
        .collect();
    let rows = catalog::resolve_refs(db, &ids).await?;
    let tracked = library_entry::Entity::find()
        .filter(library_entry::Column::UserId.eq(user_id))
        .filter(library_entry::Column::MediaId.is_in(rows.into_values()))
        .one(db)
        .await?;
    Ok(tracked.is_some())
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
    let mut any = Condition::any();
    for (provider, id) in ids.refs() {
        any = any.add(
            Condition::all()
                .add(media_ref::Column::Provider.eq(provider))
                .add(media_ref::Column::ExternalId.eq(id)),
        );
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
        (Some(ours), Some(theirs)) => (ours - *theirs).num_days().unsigned_abs() <= SAME_AIR_DATE,
        _ => true,
    })
}
