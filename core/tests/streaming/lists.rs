//! The lists a linked service may show: what is on them, in which order, and
//! by which ids.

use stacks_core::blocklist::BlocklistService;
use stacks_core::library::{EntryPatch, EntryPosition};
use stacks_core::media::{MediaId, Provider};
use stacks_core::streaming::lists::{ListWindow, SharedList, shared_list};

use super::anime::{PART_1, SHOW, split_in_two};
use super::*;
use crate::streaming_world as world;

impl World {
    /// Add a movie to the library, as `patch` has it.
    async fn add(&self, id: i32, patch: EntryPatch) -> media::Model {
        let movie = common::movie(&self.t.db, id).await;
        let added = self.library.upsert(self.ada.id, movie.id, patch).await;
        added.unwrap();
        movie
    }

    async fn window(
        &self,
        list: SharedList,
        after: Option<&EntryPosition>,
        limit: u64,
    ) -> ListWindow {
        let window = shared_list(&self.t.db, self.ada.id, list, after, limit).await;
        window.unwrap()
    }

    /// The numbers of everything on a list, read in one window.
    async fn listed(&self, list: SharedList) -> Vec<i32> {
        let window = self.window(list, None, 200).await;
        assert_eq!(window.next, None);
        numbers(&window)
    }
}

fn numbers(window: &ListWindow) -> Vec<i32> {
    window.titles.iter().map(|t| t.id.numeric).collect()
}

fn planned() -> EntryPatch {
    EntryPatch::default()
}

fn favourite() -> EntryPatch {
    EntryPatch {
        favourite: Some(true),
        ..EntryPatch::default()
    }
}

#[tokio::test]
async fn a_list_is_paged_from_the_title_added_last() {
    let w = world!();
    let mut movies = Vec::new();
    for id in 1..=5 {
        movies.push(w.add(id, planned()).await);
    }
    let first = w.window(SharedList::Planned, None, 2).await;
    assert_eq!(numbers(&first), [5, 4]);

    // Neither an edit nor an addition moves what is still to come.
    w.add(3, favourite()).await;
    w.add(6, planned()).await;
    let second = w.window(SharedList::Planned, first.next.as_ref(), 2).await;
    assert_eq!(numbers(&second), [3, 2]);
    let last = w.window(SharedList::Planned, second.next.as_ref(), 2).await;
    assert_eq!((numbers(&last), last.next), (vec![1], None));

    // Once it is started, a title is not planned any more. It stays a
    // favourite.
    w.log(&movies[2], PlayBatch::Movie, None).await;
    assert_eq!(w.listed(SharedList::Planned).await, [6, 5, 4, 2, 1]);
    assert_eq!(w.listed(SharedList::Favourites).await, [3]);
}

#[tokio::test]
async fn deleted_and_blocked_titles_are_on_no_list() {
    let w = world!();
    let mut movies = Vec::new();
    for id in 1..=3 {
        movies.push(w.add(id, favourite()).await);
    }
    let blocklist = BlocklistService::new(w.t.db.clone());
    w.library.delete(w.ada.id, movies[0].id).await.unwrap();
    blocklist.block(w.ada.id, movies[1].id).await.unwrap();
    // What somebody else blocked is no matter.
    let bob = common::user(&w.t.db).await;
    blocklist.block(bob.id, movies[2].id).await.unwrap();
    for list in [SharedList::Planned, SharedList::Favourites] {
        assert_eq!(w.listed(list).await, [3], "{list:?}");
    }

    w.library.restore(w.ada.id, movies[0].id).await.unwrap();
    blocklist.unblock(w.ada.id, movies[1].id).await.unwrap();
    assert_eq!(w.listed(SharedList::Planned).await, [3, 2, 1]);
}

#[tokio::test]
async fn an_anilist_entry_is_named_by_its_show_too() {
    let w = world!();
    split_in_two(&w);
    let den = w.linked("Den").await;
    w.fetch(Provider::Tmdb, SHOW).await;
    let plan = async |id| {
        let entry = w.fetch(Provider::AniList, id).await;
        let added = w.library.upsert(w.ada.id, entry.id, planned()).await;
        added.unwrap();
    };
    plan(PART_1).await;
    let ids = async || {
        let window = w.window(SharedList::Planned, None, 1).await;
        let title = window.titles.into_iter().next().unwrap();
        let id = MediaId::new(Provider::AniList, MediaKind::Show, PART_1);
        assert_eq!(title.id, id);
        title.ids
    };
    let own = TitleIds {
        anilist: Some(PART_1),
        ..TitleIds::default()
    };
    // The season that holds it is not known yet.
    assert_eq!(ids().await, own);

    w.receive(&den, &[finished(episode(tmdb(SHOW), 3, 13), ago(8))])
        .await;
    w.run_jobs().await;
    let both = TitleIds {
        tmdb: Some(SHOW),
        ..own
    };
    assert_eq!(ids().await, both);
}
