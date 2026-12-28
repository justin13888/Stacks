//! What a user decided about titles that matched nothing exactly: which title
//! each is, or that it is to be left out. A choice for an episode covers the
//! later ones of its season too, up to where another choice begins.

use sea_orm::ActiveValue::{NotSet, Set, Unchanged};
use sea_orm::sea_query::Condition;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder,
};
use uuid::Uuid;

use super::Title;
use super::matching::Renumbered;
use crate::entity::enums::{MediaKind, RefProvider};
use crate::entity::{anime_choice, media, media_ref};
use crate::media::catalog;

/// What a user's choice says of a title.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Decided {
    Title(Box<media::Model>, Renumbered),
    Dismissed,
}

/// What `user_id` chose for `wanted`, if they did.
pub(super) async fn decided<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    wanted: &Title,
) -> Result<Option<Decided>, DbErr> {
    let (kind, ids) = wanted.kind_and_ids();
    let mut named = Condition::any();
    for (provider, id) in ids.refs() {
        named = named.add(
            Condition::all()
                .add(anime_choice::Column::Provider.eq(provider))
                .add(anime_choice::Column::ExternalId.eq(id)),
        );
    }
    if named.is_empty() {
        return Ok(None);
    }
    let mut query = anime_choice::Entity::find()
        .filter(anime_choice::Column::UserId.eq(user_id))
        .filter(anime_choice::Column::Kind.eq(kind))
        .filter(named);
    if let Title::Episode { season, number, .. } = wanted {
        query = query
            .filter(anime_choice::Column::Season.eq(*season))
            .filter(anime_choice::Column::FromEpisode.lte(*number));
    }
    let chosen = query
        .order_by_desc(anime_choice::Column::FromEpisode)
        .order_by_desc(anime_choice::Column::UpdatedAt)
        .one(db)
        .await?;
    let Some(chosen) = chosen else {
        return Ok(None);
    };
    let Some(target) = chosen.media_id else {
        return Ok(Some(Decided::Dismissed));
    };
    let target = media::Entity::find_by_id(target)
        .one(db)
        .await?
        .ok_or_else(|| DbErr::RecordNotFound(format!("the title of choice {}", chosen.id)))?;
    let at = match wanted {
        Title::Movie { .. } => None,
        Title::Episode { number, .. } => {
            let from = chosen.from_episode.unwrap_or_default();
            let season = chosen.target_season.unwrap_or_default();
            let first = chosen.target_episode.unwrap_or_default();
            let Some(at) = first.checked_add(number - from) else {
                return Ok(None);
            };
            if !has_episode(db, &target, season, at).await? {
                // The season goes on in another title.
                return Ok(None);
            }
            Some((season, at))
        }
    };
    Ok(Some(Decided::Title(Box::new(target), at)))
}

/// Whether a show has room for an episode, as far as the catalog knows. An
/// AniList title is one season, numbered as the first.
pub(super) async fn has_episode<C: ConnectionTrait>(
    db: &C,
    show: &media::Model,
    season: i32,
    number: i32,
) -> Result<bool, DbErr> {
    let by_anilist = media_ref::Entity::find()
        .filter(media_ref::Column::MediaId.eq(show.id))
        .filter(media_ref::Column::IsPrimary.eq(true))
        .filter(media_ref::Column::Provider.eq(RefProvider::Anilist))
        .one(db)
        .await?
        .is_some();
    if by_anilist {
        let count = show.episode_count;
        return Ok(season == 1 && number >= 1 && count.is_none_or(|count| number <= count));
    }
    let seasons = catalog::seasons_of(db, show.id).await?;
    let Some(listed) = seasons.iter().find(|s| s.number == season) else {
        // Nothing is known of a show that has yet to be fetched.
        return Ok(seasons.is_empty());
    };
    if listed.episode_count.is_none_or(|count| number <= count) {
        return Ok(true);
    }
    // A season need not count from 1.
    let known = catalog::find_episode(db, show.id, season, number).await?;
    Ok(known.is_some())
}

/// Remember what `user_id` chose for `title` and the later episodes of its
/// season. `None` is to leave it out. Returns whether there is an id to
/// remember it by.
pub(super) async fn remember<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    title: &Title,
    target: Option<(Uuid, Renumbered)>,
) -> Result<bool, DbErr> {
    let (kind, ids) = title.kind_and_ids();
    let Some((provider, external_id)) = ids.refs().into_iter().next() else {
        return Ok(false);
    };
    let (season, from_episode) = match title {
        Title::Movie { .. } => (None, None),
        Title::Episode { season, number, .. } => (Some(*season), Some(*number)),
    };
    let (media_id, at) = match target {
        Some((media_id, at)) => (Some(media_id), at),
        None => (None, None),
    };
    let same = |column: anime_choice::Column, value: Option<i32>| match value {
        Some(value) => column.eq(value),
        None => column.is_null(),
    };
    let known = anime_choice::Entity::find()
        .filter(anime_choice::Column::UserId.eq(user_id))
        .filter(anime_choice::Column::Provider.eq(provider))
        .filter(anime_choice::Column::Kind.eq(kind))
        .filter(anime_choice::Column::ExternalId.eq(external_id.clone()))
        .filter(same(anime_choice::Column::Season, season))
        .filter(same(anime_choice::Column::FromEpisode, from_episode))
        .one(db)
        .await?;
    let mut row = anime_choice::ActiveModel {
        media_id: Set(media_id),
        target_season: Set(at.map(|(season, _)| season)),
        target_episode: Set(at.map(|(_, number)| number)),
        ..Default::default()
    };
    match known {
        Some(known) => {
            row.id = Unchanged(known.id);
            row.update(db).await?;
        }
        None => {
            row.id = Set(Uuid::now_v7());
            row.user_id = Set(user_id);
            row.provider = Set(provider);
            row.kind = Set(kind);
            row.external_id = Set(external_id);
            row.season = Set(season);
            row.from_episode = Set(from_episode);
            row.created_at = NotSet;
            row.updated_at = NotSet;
            row.insert(db).await?;
        }
    }
    Ok(true)
}

/// Whether `kind` is what `title` is of.
pub(super) fn same_kind(title: &Title, kind: MediaKind) -> bool {
    title.kind_and_ids().0 == kind
}
