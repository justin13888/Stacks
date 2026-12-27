//! What a pasted MyDramaList list leaves to its owner beyond its titles: what
//! becomes of the lists that are no status of Stacks', and of the titles it
//! calls completed with no episode watched.

use std::collections::{BTreeMap, HashMap};

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::decisions::{DecideError, include, move_rows};
use super::stored::row_of;
use crate::entity::enums::{EntryStatus, ImportOutcome, ImportStatus, MediaKind};
use crate::entity::{import, import_item, media};
use crate::import_export::error::ImportExportError;
use crate::import_export::models::{ImportEntry, ListChoice, MAX_EPISODES, UnmappedList};

/// What the titles of each list become, for the lists already decided about.
///
/// One that is [`ListChoice::SetAside`] has every row set aside: taking one
/// back in asks about the list again.
pub type ListChoices = BTreeMap<UnmappedList, ListChoice>;

pub fn list_choices(import: &import::Model) -> Result<ListChoices, ImportExportError> {
    serde_json::from_value(import.list_choices.clone())
        .map_err(|e| ImportExportError::Serialization(e.to_string()))
}

/// Why a row logs other episodes than its file counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeNote {
    /// The file says it is completed and counts no episode watched, so none
    /// is logged.
    NoneWatched,
    /// The same, and its owner says they were watched.
    MarkedWatched,
    /// The row is about a later season of its title. Its episodes would be
    /// logged as season 1's, so they are not.
    LaterSeason,
    /// It looks to be about a later season, and its owner says it is not, so
    /// its episodes are logged.
    FirstSeason,
}

pub fn episode_note(item: &import_item::Model, entry: &ImportEntry) -> Option<EpisodeNote> {
    if is_later(item) && entry.progress.is_some() {
        Some(EpisodeNote::LaterSeason)
    } else if !entry.none_watched() {
        (item.later_season && item.first_season).then_some(EpisodeNote::FirstSeason)
    } else if item.marked_watched.is_some() {
        Some(EpisodeNote::MarkedWatched)
    } else {
        Some(EpisodeNote::NoneWatched)
    }
}

/// Whether a row's episodes are taken as those of a later season: it looks
/// so, and its owner has not said otherwise.
fn is_later(item: &import_item::Model) -> bool {
    item.later_season && !item.first_season
}

/// What adopting a row is to do with its title, before the library is looked
/// at.
pub(super) enum Intent {
    /// Fill the library in from this.
    Track(ImportEntry),
    /// Put the title on the blocklist.
    Block(ImportEntry),
}

/// The row with what its owner decided about it; `None` while its list waits
/// for a decision, or is left out.
pub(super) fn intent(item: &import_item::Model, choices: &ListChoices) -> Option<Intent> {
    let mut entry = row_of(item).ok()?;
    if let Some(list) = entry.list {
        match choices.get(&list)? {
            ListChoice::Planning => entry.status = Some(EntryStatus::Planning.as_str().to_owned()),
            ListChoice::Blocklist => return Some(Intent::Block(entry)),
            ListChoice::SetAside => return None,
        }
    }
    if is_later(item) {
        entry.progress = None;
    } else if entry.none_watched()
        && let Some(watched) = item.marked_watched
    {
        entry.progress = Some(watched);
    }
    Some(Intent::Track(entry))
}

/// The list a row is on, when that is no status of Stacks'.
pub fn list_of(item: &import_item::Model) -> Option<UnmappedList> {
    let list = item.raw.get("list")?.clone();
    serde_json::from_value(list).ok()
}

/// Whether a row's title is to go on the blocklist, so that what is on it
/// matters to the row's plan.
pub(super) fn blocks(item: &import_item::Model, choices: &ListChoices) -> bool {
    list_of(item).and_then(|list| choices.get(&list)) == Some(&ListChoice::Blocklist)
}

/// Decide what the titles on `list` become. The rows follow a choice to leave
/// them out, and come back when it is taken back.
pub(super) async fn place(
    txn: &DatabaseTransaction,
    import: &import::Model,
    items: &[import_item::Model],
    list: UnmappedList,
    choice: ListChoice,
) -> Result<(), DecideError> {
    // A row not read yet could not follow the choice.
    if import.status != ImportStatus::Planned {
        return Err(DecideError::NotPlanned(import.status));
    }
    let mut choices = list_choices(import)?;
    let was = choices.insert(list, choice);
    let rows = items.iter().filter(|i| list_of(i) == Some(list));
    if choice == ListChoice::SetAside {
        move_rows(txn, rows, ImportOutcome::SetAside).await?;
    } else if was == Some(ListChoice::SetAside) {
        let rows: Vec<&import_item::Model> = rows.collect();
        include(txn, import, &rows).await?;
    }
    write(txn, import.id, &choices).await
}

/// Ask again about a list that was left out, now that some of its rows are
/// taken back in.
pub(super) async fn reopen(
    txn: &DatabaseTransaction,
    import: &import::Model,
    rows: impl Iterator<Item = &import_item::Model>,
) -> Result<(), DecideError> {
    let mut choices = list_choices(import)?;
    let before = choices.len();
    for list in rows.filter_map(list_of) {
        if choices.get(&list) == Some(&ListChoice::SetAside) {
            choices.remove(&list);
        }
    }
    if choices.len() == before {
        return Ok(());
    }
    write(txn, import.id, &choices).await
}

async fn write(
    txn: &DatabaseTransaction,
    import_id: Uuid,
    choices: &ListChoices,
) -> Result<(), DecideError> {
    let choices = serde_json::to_value(choices)
        .map_err(|e| ImportExportError::Serialization(e.to_string()))?;
    import::ActiveModel {
        id: Unchanged(import_id),
        list_choices: Set(choices),
        ..Default::default()
    }
    .update_without_returning(txn)
    .await?;
    Ok(())
}

/// Whether a row can be marked watched, or that taken back.
pub(super) fn can_mark(item: &import_item::Model) -> bool {
    let note = row_of(item).ok().and_then(|e| episode_note(item, &e));
    item.outcome == ImportOutcome::Matched
        && matches!(
            note,
            Some(EpisodeNote::NoneWatched | EpisodeNote::MarkedWatched)
        )
}

/// Whether a row's owner can say which season it is about: one that looks to
/// be about a later season of its title.
pub(super) fn can_place_season(item: &import_item::Model) -> bool {
    item.outcome == ImportOutcome::Matched && item.later_season
}

/// Take these rows as about their title's first season, or as they look
/// again.
pub(super) async fn place_season(
    txn: &DatabaseTransaction,
    rows: &[&import_item::Model],
    first: bool,
) -> Result<(), DecideError> {
    for item in rows {
        import_item::ActiveModel {
            id: Unchanged(item.id),
            first_season: Set(first),
            ..Default::default()
        }
        .update(txn)
        .await?;
    }
    Ok(())
}

/// Take every episode of these rows as watched, or none again. The episodes
/// are as many as the file says there are, or else as many as the catalog has
/// for a title of one season. A row of which neither is known is left as it
/// is, or refused when it was `named`.
pub(super) async fn mark(
    txn: &DatabaseTransaction,
    rows: &[&import_item::Model],
    watched: bool,
    named: bool,
) -> Result<(), DecideError> {
    let titles: Vec<Uuid> = rows.iter().filter_map(|i| i.matched_media_id).collect();
    let titles: HashMap<Uuid, media::Model> = media::Entity::find()
        .filter(media::Column::Id.is_in(titles))
        .all(txn)
        .await?
        .into_iter()
        .map(|m| (m.id, m))
        .collect();
    for item in rows {
        let marked = if watched {
            let title = item.matched_media_id.and_then(|id| titles.get(&id));
            let entry = row_of(item).map_err(ImportExportError::Internal)?;
            match title.and_then(|t| episodes(&entry, t)) {
                Some(n) => Some(n),
                None if named => {
                    return Err(DecideError::NotAllowed {
                        row: item.row_number,
                        outcome: item.outcome,
                        allowed: "but neither the file nor the catalog says how many episodes \
                                  its title has",
                    });
                }
                None => continue,
            }
        } else {
            None
        };
        import_item::ActiveModel {
            id: Unchanged(item.id),
            marked_watched: Set(marked),
            ..Default::default()
        }
        .update(txn)
        .await?;
    }
    Ok(())
}

fn episodes(entry: &ImportEntry, title: &media::Model) -> Option<i32> {
    if title.kind == MediaKind::Movie {
        return Some(1);
    }
    entry
        .total_episodes
        .or_else(|| {
            title
                .episode_count
                .filter(|_| title.season_count == Some(1))
        })
        .filter(|n| (1..=MAX_EPISODES).contains(n))
}
