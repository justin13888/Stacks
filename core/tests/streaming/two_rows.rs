//! Where to resume a title that the catalog has twice, from TMDB and from
//! AniList, when the one in the user's library changes.

use stacks_core::entity::enums::Category;
use stacks_core::entity::resume_position;
use stacks_core::library::EntryPatch;
use stacks_core::media::{MediaId, Provider, catalog};

use super::anime::{PART_2, SHOW, split_in_two};
use super::resuming::{MINUTE, stopped};
use super::*;
use crate::streaming_world as world;

/// A film by both of its ids.
fn both() -> Title {
    Title::Movie {
        ids: TitleIds {
            anilist: Some(21519),
            ..tmdb(1)
        },
    }
}

impl World {
    async fn add_to_library(&self, media: &media::Model) {
        let added = self
            .library
            .upsert(self.ada.id, media.id, EntryPatch::default());
        added.await.unwrap();
    }

    /// AniList's row of a title, new to the library.
    async fn add_entry(&self, kind: MediaKind, id: i32, title: &str) -> media::Model {
        let mut snapshot = common::snapshot(kind, 0, title);
        snapshot.id = MediaId::new(Provider::AniList, kind, id);
        let entry = catalog::upsert_snapshot(&self.t.db, &snapshot).await;
        let entry = entry.unwrap();
        self.add_to_library(&entry).await;
        entry
    }

    /// AniList's row of the film, new to the library.
    async fn add_by_anilist(&self) -> media::Model {
        self.add_entry(MediaKind::Movie, 21519, "Kimi no Na wa.")
            .await
    }

    /// The title of every position, and how many minutes in it is.
    async fn stopped_in(&self) -> Vec<(Uuid, Option<i64>)> {
        let all = resume_position::Entity::find().all(&self.t.db).await;
        let of = |p: &resume_position::Model| (p.media_id, p.position_ms.map(|ms| ms / MINUTE));
        all.unwrap().iter().map(of).collect()
    }
}

#[tokio::test]
async fn a_newer_position_replaces_the_one_of_the_other_row() {
    let w = world!();
    let den = w.linked("Den").await;
    let by_tmdb = common::movie(&w.t.db, 1).await;
    w.receive(&den, &[stopped(both(), ago(5), 30)]).await;
    assert_eq!(w.stopped_in().await, [(by_tmdb.id, Some(30))]);

    let film = w.add_by_anilist().await;
    let state = w.state(both()).await.unwrap();
    assert_eq!(state.position.map(|p| p.position_ms), Some(30 * MINUTE));
    // An older one arrives late: the one there stands, for the user's row.
    w.receive(&den, &[stopped(both(), ago(6), 10)]).await;
    assert_eq!(w.stopped_in().await, [(film.id, Some(30))]);
    w.receive(&den, &[stopped(both(), ago(4), 50)]).await;
    assert_eq!(w.stopped_in().await, [(film.id, Some(50))]);
    let next = w.library.up_next(w.ada.id).await.unwrap();
    let next: Vec<Uuid> = next.iter().map(|n| n.media.id).collect();
    assert_eq!(next, [film.id]);
}

#[tokio::test]
async fn a_finish_or_an_unwatching_clears_the_position_of_the_other_row() {
    for end in [finished(both(), ago(3)), unwatched(both(), ago(3))] {
        let w = world!();
        let den = w.linked("Den").await;
        common::movie(&w.t.db, 1).await;
        w.receive(&den, &[stopped(both(), ago(5), 30)]).await;
        w.add_by_anilist().await;
        w.receive(&den, std::slice::from_ref(&end)).await;
        let live = async || {
            let all = w.stopped_in().await;
            all.iter().filter_map(|(_, minute)| *minute).next()
        };
        assert_eq!(live().await, None, "{end:?}");
        assert!(w.library.up_next(w.ada.id).await.unwrap().is_empty());
        w.receive(&den, &[stopped(both(), ago(4), 40)]).await;
        assert_eq!(live().await, None, "from before: {end:?}");
        w.receive(&den, &[stopped(both(), ago(2), 5)]).await;
        assert_eq!(live().await, Some(5), "started again: {end:?}");
    }
}

/// What ended it is known of the row that is no longer in use.
#[tokio::test]
async fn a_position_from_before_the_finish_of_the_other_row_is_not_stored() {
    let w = world!();
    let den = w.linked("Den").await;
    let by_tmdb = common::movie(&w.t.db, 1).await;
    w.receive(&den, &[finished(both(), ago(3))]).await;
    w.library.delete(w.ada.id, by_tmdb.id).await.unwrap();
    w.add_by_anilist().await;
    w.receive(&den, &[stopped(both(), ago(4), 80)]).await;
    assert_eq!(w.stopped_in().await, []);
}

/// It was watched here since, which no server's ids tie to the other row.
#[tokio::test]
async fn a_server_does_not_read_a_position_the_users_row_is_past() {
    let w = world!();
    let den = w.linked("Den").await;
    common::movie(&w.t.db, 1).await;
    w.receive(&den, &[stopped(both(), ago(5), 30)]).await;
    let film = w.add_by_anilist().await;
    w.log(&film, PlayBatch::Movie, None).await;
    let state = w.state(both()).await.unwrap();
    assert_eq!((state.plays, state.position), (1, None));
    // The next the server says of it settles the old one.
    w.receive(&den, &[stopped(both(), ago(4), 40)]).await;
    assert_eq!(w.stopped_in().await, []);
}

/// AniList's entry numbers the episode in its own way.
#[tokio::test]
async fn an_animes_position_follows_from_its_entry_to_the_show() {
    let w = world!();
    let den = w.linked("Den").await;
    split_in_two(&w);
    let show = w.fetch(Provider::Tmdb, SHOW).await;
    let ids = || TitleIds {
        anilist: Some(PART_2),
        ..tmdb(SHOW)
    };
    let stops = [14, 15].map(|n| stopped(episode(ids(), 3, n), ago(5), i64::from(n)));
    w.receive(&den, &stops).await;
    w.run_jobs().await;
    let part = w.title(Provider::AniList, PART_2).await.unwrap();
    let mut before = w.stopped_in().await;
    before.sort_unstable();
    assert_eq!(before, [(part.id, Some(14)), (part.id, Some(15))]);

    w.add_to_library(&show).await;
    let fifteenth = || episode(ids(), 3, 15);
    // The show has no such episode in the catalog yet, and it is known all the
    // same.
    let state = w.state(fifteenth()).await.unwrap();
    assert_eq!(state.position.map(|p| p.position_ms), Some(15 * MINUTE));
    w.receive(&den, &[stopped(fifteenth(), ago(4), 20)]).await;
    let mut after = w.stopped_in().await;
    after.sort_unstable_by_key(|(_, minute)| *minute);
    assert_eq!(after, [(part.id, Some(14)), (show.id, Some(20))]);
}

/// Both rows of a show that is not an anime number its episodes alike.
#[tokio::test]
async fn a_shows_position_follows_to_whichever_row_is_in_use() {
    let w = world!();
    let den = w.linked("Den").await;
    let show = common::show(&w.t.db, 7).await;
    assert!(show.fetched_at.is_some() && show.category != Category::Anime);
    let second = || {
        let ids = TitleIds {
            anilist: Some(97940),
            ..tmdb(7)
        };
        episode(ids, 1, 2)
    };
    let minute = async || {
        let state = w.state(second()).await.unwrap();
        state.position.map(|p| p.position_ms / MINUTE)
    };
    w.receive(&den, &[stopped(second(), ago(5), 10)]).await;
    assert_eq!(w.stopped_in().await, [(show.id, Some(10))]);

    let entry = w.add_entry(MediaKind::Show, 97940, "A Show").await;
    assert_eq!(minute().await, Some(10));
    w.receive(&den, &[stopped(second(), ago(4), 20)]).await;
    assert_eq!(w.stopped_in().await, [(entry.id, Some(20))]);

    // With both in the library, TMDB's is the one in use.
    w.add_to_library(&show).await;
    assert_eq!(minute().await, Some(20));
    w.receive(&den, &[stopped(second(), ago(3), 30)]).await;
    assert_eq!(w.stopped_in().await, [(show.id, Some(30))]);
}
