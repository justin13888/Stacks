//! What a user can go on with, as linked servers say where they stopped.

use stacks_core::blocklist::BlocklistService;
use stacks_core::entity::enums::EntryStatus;
use stacks_core::entity::resume_position;
use stacks_core::library::EntryPatch;
use stacks_core::library::schedule::UpNext;
use stacks_core::media::Provider;

use super::resuming::{MINUTE, stopped};
use super::*;
use crate::streaming_world as world;

impl World {
    async fn up_next(&self) -> Vec<UpNext> {
        self.library.up_next(self.ada.id).await.unwrap()
    }
}

#[tokio::test]
async fn up_next_has_what_can_be_resumed() {
    let w = world!();
    let den = w.linked("Den").await;
    let db = &w.t.db;
    let show = common::show(db, 7).await;
    let eighth = common::show(db, 8).await;
    let day = |n: i64| Some(ago(24 * n));
    let watched = |s, e| PlayBatch::Episodes(vec![(s, e)]);
    w.log(&show, watched(1, 1), day(9)).await;
    w.log(&show, watched(1, 4), day(8)).await;
    // Films, in the library and not, and an episode of a show that is not.
    let mut stops = Vec::new();
    for n in 1..=6 {
        common::movie(db, n).await;
        stops.push(stopped(movie(n), ago(24 * i64::from(n)), 10));
    }
    stops.push(stopped(episode(tmdb(8), 2, 3), ago(100), 10));
    stops.push(stopped(episode(tmdb(8), 2, 4), ago(99), 11));
    // The show's third episode, skipped, and stopped in before the fourth.
    stops.push(stopped(episode(tmdb(7), 1, 3), ago(24 * 8 + 1), 10));
    w.receive(&den, &stops).await;
    for (n, status) in [
        (2, EntryStatus::Planning),
        (3, EntryStatus::Paused),
        (4, EntryStatus::Dropped),
        (5, EntryStatus::Watching),
        (6, EntryStatus::Watching),
    ] {
        let film = common::movie(db, n).await;
        let patch = EntryPatch {
            status: Some(status),
            ..EntryPatch::default()
        };
        w.library.upsert(w.ada.id, film.id, patch).await.unwrap();
        if n == 5 {
            w.library.delete(w.ada.id, film.id).await.unwrap();
        }
        if n == 6 {
            let blocklist = BlocklistService::new(db.clone());
            blocklist.block(w.ada.id, film.id).await.unwrap();
        }
    }
    let summary = |items: Vec<UpNext>| -> Vec<_> {
        let minute = |p: resume_position::Model| p.position_ms.unwrap() / MINUTE;
        items
            .into_iter()
            .map(|i| (i.media.title, i.numbers, i.position.map(minute)))
            .collect()
    };
    let title = |id, kind| {
        let id = stacks_core::media::MediaId::new(Provider::Tmdb, kind, id);
        async move {
            stacks_core::media::catalog::find_by_ref(db, &id)
                .await
                .unwrap()
                .unwrap()
                .title
        }
    };
    let (one, two) = (
        title(1, MediaKind::Movie).await,
        title(2, MediaKind::Movie).await,
    );
    let eight = eighth.title;
    assert_eq!(
        summary(w.up_next().await),
        [
            (one.clone(), None, Some(10)),
            (two.clone(), None, Some(10)),
            (eight.clone(), Some((2, 4)), Some(11)),
        ]
    );
    // The show has no fifth episode yet. Once they stop in one, it is listed.
    w.receive(&den, &[stopped(episode(tmdb(7), 1, 5), ago(1), 33)])
        .await;
    let first = summary(w.up_next().await).remove(0);
    assert_eq!(first, (show.title.clone(), Some((1, 5)), Some(33)));
    // Back in the third, that is where they are, until they watch another.
    w.receive(&den, &[stopped(episode(tmdb(7), 1, 3), ago(0), 12)])
        .await;
    let first = summary(w.up_next().await).remove(0);
    assert_eq!(first, (show.title.clone(), Some((1, 3)), Some(12)));
    w.log(&show, watched(1, 4), Some(Utc::now())).await;
    let next = summary(w.up_next().await);
    assert!(
        next.contains(&(show.title, Some((1, 5)), Some(33))),
        "{next:?}"
    );
}
