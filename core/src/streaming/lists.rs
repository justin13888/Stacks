//! The two lists a linked service may show its user: what they plan to watch,
//! and their favourites. Nothing else of the library is in them.

use chrono::Datelike;
use sea_orm::{ConnectionTrait, DbErr};
use uuid::Uuid;

use super::{TitleIds, numbering, title_ids};
use crate::entity::enums::{EntryStatus, MediaKind};
use crate::library::listing::{EntryPosition, LibraryFilter, LibrarySort, list_entries};
use crate::media::{MediaId, catalog};

/// Which list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedList {
    Planned,
    Favourites,
}

/// A movie or a show on a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedTitle {
    pub id: MediaId,
    /// Every id the catalog has for it. An AniList entry that one TMDB season
    /// holds has the ids of that show too.
    pub ids: TitleIds,
    pub name: String,
    pub year: Option<i32>,
}

/// One window of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListWindow {
    pub titles: Vec<ListedTitle>,
    /// Where the next window starts, when there is one.
    pub next: Option<EntryPosition>,
}

/// The order of a list: a title keeps its place whatever else
/// happens to its entry, so no page repeats or skips one.
pub const ORDER: LibrarySort = LibrarySort::Added;

/// A window of the user's `list`, the last added title first, continuing after
/// `after`, which must be a position of [`ORDER`]. Titles in the trash and
/// blocked ones are left out.
pub async fn shared_list<C: ConnectionTrait>(
    db: &C,
    user_id: Uuid,
    list: SharedList,
    after: Option<&EntryPosition>,
    limit: u64,
) -> Result<ListWindow, DbErr> {
    let mut filter = LibraryFilter {
        unblocked: true,
        ..LibraryFilter::default()
    };
    match list {
        SharedList::Planned => filter.status = Some(EntryStatus::Planning),
        SharedList::Favourites => filter.favourite = Some(true),
    }
    let window = list_entries(db, user_id, &filter, ORDER, after, limit).await?;
    let next = window
        .items
        .last()
        .filter(|_| window.more)
        .map(|(entry, _)| EntryPosition::Added(entry.created_at, entry.id));

    let rows: Vec<Uuid> = window.items.iter().map(|(_, media)| media.id).collect();
    let public = catalog::primary_refs(db, &rows).await?;
    let mut ids = title_ids(db, rows).await?;
    let shows = numbering::seasons_of(db, &ids).await?;
    let titles = window.items.into_iter().filter_map(|(_, media)| {
        let mut ids = ids.remove(&media.id).unwrap_or_default();
        if media.kind == MediaKind::Show
            && let Some((_, show)) = shows.get(&media.id)
        {
            ids.tmdb = show.tmdb;
        }
        Some(ListedTitle {
            id: public.get(&media.id)?.clone(),
            ids,
            year: media.start_date.map(|date| date.year()),
            name: media.title,
        })
    });
    Ok(ListWindow {
        titles: titles.collect(),
        next,
    })
}
