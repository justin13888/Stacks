//! The episodes of an AniList entry, as the season and episode of the TMDB
//! show that a streaming server has.

use std::collections::HashMap;

use sea_orm::sea_query::SelectStatement;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryFilter, QuerySelect,
    QueryTrait, Statement, TransactionSession, TransactionTrait,
};
use uuid::Uuid;

use super::TitleIds;
use crate::entity::anime_lookup;
use crate::jobs::handlers::metadata_refresh;
use crate::media::anime_match::store::{self, Held};
use crate::media::catalog;

/// Have the TMDB shows looked for that hold the AniList entries among what
/// the link has yet to be sent. Asks once for each.
pub(super) async fn look_up<C>(db: &C, link_id: Uuid) -> Result<(), DbErr>
where
    C: ConnectionTrait + TransactionTrait,
{
    let txn = db.begin().await?;
    let new = txn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
            INSERT INTO anime_lookups (media_id)
            SELECT DISTINCT o.media_id
            FROM beam_outbox o
            JOIN media_refs r ON r.media_id = o.media_id AND r.is_primary
                AND r.provider = 'anilist' AND r.kind = 'show'
            WHERE o.link_id = $1
              AND NOT EXISTS (SELECT 1 FROM anime_lookups a WHERE a.media_id = o.media_id)
              AND NOT EXISTS (SELECT 1 FROM media_refs t
                              WHERE t.media_id = o.media_id AND t.provider = 'tmdb')
            ON CONFLICT DO NOTHING
            "#,
            [link_id.into()],
        ))
        .await?;
    if new.rows_affected() > 0 {
        metadata_refresh::match_anime(&txn).await?;
    }
    txn.commit().await
}

/// The titles whose show has yet to be found: their changes wait, in their
/// order, while the others go.
pub(super) fn waiting() -> SelectStatement {
    anime_lookup::Entity::find()
        .select_only()
        .column(anime_lookup::Column::MediaId)
        .filter(anime_lookup::Column::CheckedAt.is_null())
        .into_query()
}

/// The TMDB season that holds each AniList entry among `titles`, by the
/// entry's title, with the show's ids.
pub(super) async fn seasons_of<C: ConnectionTrait>(
    db: &C,
    titles: &HashMap<Uuid, TitleIds>,
) -> Result<HashMap<Uuid, (Held, TitleIds)>, DbErr> {
    let entry = |ids: &TitleIds| ids.anilist.filter(|_| ids.tmdb.is_none());
    let entries: Vec<i32> = titles.values().filter_map(entry).collect();
    let seasons = seasons_holding(db, &entries).await?;
    Ok(titles
        .iter()
        .filter_map(|(id, ids)| Some((*id, seasons.get(&entry(ids)?)?.clone())))
        .collect())
}

/// The TMDB season that holds each of the AniList `entries`, by the entry,
/// with the show's ids.
pub(super) async fn seasons_holding<C: ConnectionTrait>(
    db: &C,
    entries: &[i32],
) -> Result<HashMap<i32, (Held, TitleIds)>, DbErr> {
    let held = store::held_by(db, entries).await?;
    let shows: Vec<Uuid> = held.values().map(|held| held.media_id).collect();
    let public = catalog::primary_refs(db, &shows).await?;
    Ok(held
        .into_iter()
        .map(|(entry, held)| {
            let show = TitleIds {
                tmdb: public.get(&held.media_id).map(|id| id.numeric),
                ..TitleIds::default()
            };
            (entry, (held, show))
        })
        .collect())
}
