//! Where to resume a title: what linked servers say of it, what clears it and
//! which other servers hear of it.

use stacks_core::entity::enums::{BeamEventOutcome, WatchChangeKind};
use stacks_core::entity::resume_position;
use stacks_core::import_export::backup::{self, RestoreOptions};
use stacks_core::library::{LibraryError, ResumePoint, positions};
use stacks_core::media::Provider;
use stacks_core::streaming::unmatched;

use super::anime::{PART_2, SHOW, split_in_two};
use super::*;
use crate::streaming_world as world;

pub const MINUTE: i64 = 60_000;

/// `minutes` into a film of two hours.
fn at_minute(minutes: i64) -> Change {
    let point = ResumePoint {
        position_ms: minutes * MINUTE,
        duration_ms: Some(120 * MINUTE),
    };
    Change::Progress {
        position: Some(point),
    }
}

/// `title` stopped `minutes` in, at `at`.
pub fn stopped(title: Title, at: DateTime<Utc>, minutes: i64) -> WatchChange {
    changed(title, at, at_minute(minutes))
}

fn cleared(title: Title, at: DateTime<Utc>) -> WatchChange {
    changed(title, at, Change::Progress { position: None })
}

impl World {
    async fn stops(&self) -> Vec<resume_position::Model> {
        let all = resume_position::Entity::find().all(&self.t.db).await;
        all.unwrap()
    }

    /// How many minutes in the user can resume the one title there is.
    async fn minute(&self) -> Option<i64> {
        let all = self.stops().await;
        assert!(all.len() <= 1, "{all:?}");
        Some(all.first()?.point()?.position_ms / MINUTE)
    }

    /// What `link`'s server was sent, with the waits for the next position of
    /// a title over.
    async fn sent(&self, link: &beam_link::Model) -> Vec<(Title, DateTime<Utc>, Change)> {
        self.sql("UPDATE beam_outbox SET sent_at = sent_at - interval '30 seconds'")
            .await;
        while self.send().await > 0 {}
        let sent = self.beams.take(link).into_iter();
        sent.map(|c| (c.title, c.at, c.change)).collect()
    }
}

#[tokio::test]
async fn a_newer_position_replaces_the_one_there_and_an_older_one_does_not() {
    let w = world!();
    let den = w.linked("Den").await;
    let newest = stopped(movie(1), ago(2), 30);
    w.receive(&den, &[stopped(movie(1), ago(4), 10), newest.clone()])
        .await;
    w.receive(&den, &[stopped(movie(1), ago(3), 20)]).await;
    assert_eq!(w.minute().await, Some(30));
    let [stop] = &w.stops().await[..] else {
        panic!("one position")
    };
    assert_eq!(stop.changed_at.to_utc(), newest.at);
    assert_eq!((stop.link_id, stop.episode_id), (Some(den.id), None));
    assert_eq!(stop.duration_ms, Some(120 * MINUTE));
    // The title is known, but it is not in the library.
    let film = media::Entity::find_by_id(stop.media_id).one(&w.t.db).await;
    assert_eq!(w.plays(&film.unwrap().unwrap()).await, None);

    // Repeated, it changes nothing, even with a clock that is ahead.
    let ahead = stopped(movie(1), Utc::now() + TimeDelta::hours(1), 40);
    w.receive(&den, std::slice::from_ref(&ahead)).await;
    let before = w.stops().await;
    assert!(before[0].changed_at.to_utc() <= Utc::now());
    w.receive(&den, &[ahead, newest]).await;
    assert_eq!(w.stops().await, before);
}

#[tokio::test]
async fn finishing_or_unwatching_clears_a_position_that_is_not_newer() {
    let w = world!();
    let den = w.linked("Den").await;
    for (n, end) in [
        (1, finished(movie(1), ago(3))),
        (2, unwatched(movie(2), ago(3))),
    ] {
        let title = movie(n);
        let minute = async || {
            let all = w.stops().await;
            let latest = all.iter().max_by_key(|p| p.id).unwrap();
            latest.point().map(|p| p.position_ms / MINUTE)
        };
        w.receive(&den, &[stopped(title.clone(), ago(4), 80), end.clone()])
            .await;
        assert_eq!(minute().await, None, "{end:?}");
        // One from before arrives late.
        w.receive(
            &den,
            &[stopped(title.clone(), ago(4) + TimeDelta::minutes(9), 89)],
        )
        .await;
        assert_eq!(minute().await, None, "{end:?}");
        // They started it again.
        w.receive(&den, &[stopped(title.clone(), ago(2), 5)]).await;
        let late = WatchChange {
            id: Uuid::now_v7(),
            ..end
        };
        w.receive(&den, &[late]).await;
        assert_eq!(minute().await, Some(5), "the position is newer");
    }
}

/// Nothing was stored that the finish could clear.
#[tokio::test]
async fn a_position_from_before_the_finish_is_never_stored() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    w.receive(&den, &[finished(movie(1), ago(3))]).await;
    w.receive(&attic, &[stopped(movie(1), ago(4), 80)]).await;
    // Unwatched, a title that was never in the library.
    w.receive(&den, &[unwatched(movie(2), ago(3))]).await;
    w.receive(&attic, &[stopped(movie(2), ago(4), 80)]).await;
    // Watched here.
    let film = common::movie(&w.t.db, 3).await;
    w.log(&film, PlayBatch::Movie, Some(ago(100))).await;
    w.receive(&attic, &[stopped(movie(3), ago(4), 80)]).await;
    assert_eq!(w.stops().await, []);
    let ignored = |e: &&beam_event::Model| e.kind == WatchChangeKind::Progress;
    let events = w.events().await;
    let mut positions = events.iter().filter(ignored);
    assert!(positions.all(|e| e.outcome == BeamEventOutcome::Ignored));
}

#[tokio::test]
async fn a_position_goes_to_the_other_servers_and_never_back() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    common::show(&w.t.db, 7).await;
    let show = episode(tmdb(7), 1, 2);
    let first = stopped(show.clone(), ago(2), 10);
    w.receive(&den, std::slice::from_ref(&first)).await;
    let said = |c: &WatchChange| (c.title.clone(), c.at, c.change.clone());
    assert_eq!(w.sent(&attic).await, [said(&first)]);
    // They carry on there.
    let second = stopped(show.clone(), ago(1), 25);
    w.receive(&attic, std::slice::from_ref(&second)).await;
    assert_eq!(w.minute().await, Some(25));
    assert_eq!(w.sent(&den).await, [said(&second)]);
    assert_eq!(w.sent(&attic).await, []);
    // One that lost is not passed on, and clearing is.
    w.receive(&den, &[first]).await;
    w.receive(&den, &[stopped(show.clone(), ago(2), 11)]).await;
    assert_eq!(w.sent(&attic).await, []);
    let done = cleared(show, Utc::now().trunc_subsecs(6));
    w.receive(&den, std::slice::from_ref(&done)).await;
    assert_eq!(w.minute().await, None);
    assert_eq!(w.sent(&attic).await, [said(&done)]);
}

/// A server that is down gets the last of them, and one that is up at most one
/// every half a minute.
#[tokio::test]
async fn only_the_latest_waiting_position_of_a_title_is_sent() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    w.beams.with(|b| b.down.insert("Attic".into()));
    for (hours, minutes) in [(5, 10), (4, 20), (3, 30)] {
        w.receive(&den, &[stopped(movie(1), ago(hours), minutes)])
            .await;
        w.send().await;
    }
    w.receive(&den, &[stopped(movie(2), ago(3), 40)]).await;
    w.beams.with(|b| b.down.clear());
    w.send().await;
    let changes = |sent: Vec<WatchChange>| -> Vec<_> {
        sent.into_iter().map(|c| (c.title, c.change)).collect()
    };
    assert_eq!(
        changes(w.beams.take(&attic)),
        [(movie(1), at_minute(30)), (movie(2), at_minute(40))]
    );

    for (hours, minutes) in [(2, 50), (1, 60)] {
        w.receive(&den, &[stopped(movie(1), ago(hours), minutes)])
            .await;
        assert_eq!(w.send().await, 0, "too soon after the last");
    }
    // Watching it does not wait.
    let film = common::movie(&w.t.db, 3).await;
    w.log(&film, PlayBatch::Movie, None).await;
    assert_eq!(w.send().await, 2, "to both");
    w.beams.take(&attic);
    let [(title, _, change)] = &w.sent(&attic).await[..] else {
        panic!("one position")
    };
    assert_eq!((title, change), (&movie(1), &at_minute(60)));
    w.sent(&attic).await;
    assert_eq!(common::count(&w.t.db, "beam_outbox").await, 0);
}

/// Replaced while its request is under way, it still holds up the next.
#[tokio::test]
async fn a_position_replaced_in_flight_counts_as_sent() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    w.receive(&den, &[stopped(movie(1), ago(3), 10)]).await;
    // The server answers once the next position has taken the row's place.
    w.sql(
        "CREATE FUNCTION test_replace() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.next_attempt_at > now() + interval '1 minute' THEN \
         UPDATE beam_outbox SET id = uuidv7(), position_ms = 1200000 WHERE sent_at IS NULL; \
         END IF; RETURN NEW; END $$; \
         CREATE TRIGGER test_replace AFTER UPDATE ON beam_link_sync \
         FOR EACH ROW WHEN (OLD.attempts = 0 AND OLD.next_attempt_at > now()) \
         EXECUTE FUNCTION test_replace()",
    )
    .await;
    w.send().await;
    w.sql("DROP TRIGGER test_replace ON beam_link_sync").await;
    let sent = w.beams.take(&attic);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].change, at_minute(10));
    assert_eq!(w.send().await, 0, "too soon");
    let [(_, _, change)] = &w.sent(&attic).await[..] else {
        panic!("the newer one")
    };
    assert_eq!(*change, at_minute(20));
}

/// Finishing it on one server while another has a newer position, and the
/// other way around.
#[tokio::test]
async fn a_finish_leaves_the_newer_position_of_another_server() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    w.receive(&attic, &[stopped(movie(1), ago(1), 15)]).await;
    w.sent(&den).await;
    let end = finished(movie(1), ago(2));
    w.receive(&den, std::slice::from_ref(&end)).await;
    assert_eq!(w.minute().await, Some(15));
    // The other server hears of the play, and decides the same way.
    assert_eq!(w.sent(&attic).await, [(end.title, end.at, end.change)]);

    let end = finished(movie(1), Utc::now().trunc_subsecs(6));
    w.receive(&den, std::slice::from_ref(&end)).await;
    assert_eq!(w.minute().await, None);
    let sent = w.sent(&attic).await;
    assert_eq!(
        sent,
        [(end.title, end.at, end.change)],
        "the play clears it"
    );
}

/// A finish that adds no play is not passed on, so the cleared position is.
#[tokio::test]
async fn the_other_servers_hear_of_a_position_that_no_play_clears() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    let film = common::movie(&w.t.db, 1).await;
    w.log(&film, PlayBatch::Movie, None).await;
    let stop = stopped(movie(1), Utc::now().trunc_subsecs(6), 118);
    w.receive(&attic, &[stop]).await;
    assert_eq!(w.minute().await, Some(118));
    w.sent(&den).await;
    w.sent(&attic).await;
    let end = finished(movie(1), Utc::now().trunc_subsecs(6));
    w.receive(&den, std::slice::from_ref(&end)).await;
    assert_eq!(w.tally(&film).await, (1, 0), "the same play");
    assert_eq!(w.minute().await, None);
    let gone = Change::Progress { position: None };
    assert_eq!(w.sent(&attic).await, [(movie(1), end.at, gone)]);
    assert_eq!(w.sent(&den).await, []);
}

#[tokio::test]
async fn watching_it_here_clears_the_position() {
    let w = world!();
    let den = w.linked("Den").await;
    let show = common::show(&w.t.db, 7).await;
    let stops = [1, 2, 3].map(|n| stopped(episode(tmdb(7), 1, n), ago(1), 10));
    w.receive(&den, &stops).await;
    w.log(&show, PlayBatch::Unwatched(vec![(1, 1), (1, 2)]), None)
        .await;
    let left = positions::of_title(&w.t.db, w.ada.id, show.id).await;
    let left = left.unwrap();
    assert_eq!(left.len(), 1);
    // The server is told of the plays alone.
    let sent = w.sent(&den).await;
    assert_eq!(sent.len(), 2);
    let play = |(_, _, c): &(_, _, Change)| matches!(c, Change::Play { .. });
    assert!(sent.iter().all(play));
}

#[tokio::test]
async fn a_user_clears_a_position_on_every_server() {
    let w = world!();
    let (den, attic) = (w.linked("Den").await, w.linked("Attic").await);
    w.receive(&den, &[stopped(movie(1), ago(1), 10)]).await;
    w.sent(&attic).await;
    let id = w.stops().await[0].id;
    let eve = common::user(&w.t.db).await;
    let refused = |r| matches!(r, Err(LibraryError::PositionNotFound));
    assert!(refused(positions::clear(&w.t.db, eve.id, id).await));
    positions::clear(&w.t.db, w.ada.id, id).await.unwrap();
    assert!(refused(positions::clear(&w.t.db, w.ada.id, id).await));
    assert_eq!(w.minute().await, None);
    for link in [&den, &attic] {
        let [(title, at, change)] = &w.sent(link).await[..] else {
            panic!("one change")
        };
        assert_eq!(
            (title, change),
            (&movie(1), &Change::Progress { position: None })
        );
        assert_eq!(*at, w.stops().await[0].changed_at.to_utc());
    }
    // What the server had not sent yet is older.
    w.receive(
        &den,
        &[stopped(movie(1), ago(0) - TimeDelta::minutes(1), 12)],
    )
    .await;
    assert_eq!(w.minute().await, None);
}

#[tokio::test]
async fn a_new_link_is_told_where_to_resume() {
    let w = world!();
    let den = w.linked("Den").await;
    let stop = stopped(movie(1), ago(3), 10);
    let gone = [stopped(movie(2), ago(3), 10), cleared(movie(2), ago(2))];
    w.receive(&den, std::slice::from_ref(&stop)).await;
    w.receive(&den, &gone).await;
    let attic = w.link("Attic").await;
    w.settle().await;
    let said = |sent: Vec<WatchChange>| -> Vec<_> {
        sent.into_iter()
            .map(|c| (c.title, c.at, c.change))
            .collect()
    };
    assert_eq!(
        said(w.beams.take(&attic)),
        [(stop.title.clone(), stop.at, stop.change.clone())]
    );

    // After a restore every link is, as the backup says nothing of links.
    let document = backup::export_backup(&w.t.db, w.ada.id).await.unwrap();
    w.sql("DELETE FROM resume_positions").await;
    let bytes = serde_json::to_vec(&document).unwrap();
    backup::restore(&w.t.db, w.ada.id, &bytes, RestoreOptions::default())
        .await
        .unwrap();
    w.sql("DELETE FROM beam_outbox").await;
    w.settle().await;
    let again = [(stop.title, stop.at, stop.change)];
    assert_eq!(said(w.beams.take(&den)), again);
    assert_eq!(said(w.beams.take(&attic)), again);
}

#[tokio::test]
async fn a_server_reads_where_to_resume_a_title_that_is_new_to_it() {
    let w = world!();
    let den = w.linked("Den").await;
    let stop = stopped(movie(1), ago(3), 10);
    w.receive(&den, std::slice::from_ref(&stop)).await;
    let state = w.state(movie(1)).await.unwrap();
    assert_eq!((state.plays, state.changed_at), (0, None));
    assert_eq!(state.position.map(|p| p.position_ms), Some(10 * MINUTE));
    assert_eq!(state.position_changed_at, Some(stop.at));

    let end = finished(movie(1), ago(2));
    w.receive(&den, std::slice::from_ref(&end)).await;
    let state = w.state(movie(1)).await.unwrap();
    assert_eq!((state.plays, state.changed_at), (1, Some(end.at)));
    assert_eq!(state.position, None);
    assert_eq!(state.position_changed_at, state.changed_at);
}

/// An anime episode whose season has yet to be looked up waits, and only its
/// last position does.
#[tokio::test]
async fn a_position_waits_for_its_title_to_be_found() {
    let w = world!();
    let den = w.linked("Den").await;
    split_in_two(&w);
    w.fetch(Provider::Tmdb, SHOW).await;
    let fifteenth = Title::Episode {
        show: tmdb(SHOW),
        season: 3,
        number: 15,
        air_date: None,
    };
    let stops = [(3, 5), (2, 9)].map(|(h, m)| stopped(fifteenth.clone(), ago(h), m));
    w.receive(&den, &stops).await;
    assert_eq!(w.stops().await, []);
    let [held] = &w.events().await[..] else {
        panic!("one event")
    };
    assert_eq!(held.outcome, BeamEventOutcome::Held);
    w.run_jobs().await;
    assert_eq!(w.minute().await, Some(9));
    let part = w.title(Provider::AniList, PART_2).await.unwrap();
    assert_eq!(w.stops().await[0].media_id, part.id);
}

/// One that is dismissed leaves nothing behind, however often it is sent.
#[tokio::test]
async fn a_dismissed_title_leaves_no_position() {
    let w = world!();
    let den = w.linked("Den").await;
    let nameless = Title::Movie {
        ids: TitleIds {
            tvdb: Some(4242),
            ..TitleIds::default()
        },
    };
    w.receive(&den, &[stopped(nameless.clone(), ago(3), 5)])
        .await;
    let [listed] = &unmatched(&w.t.db, w.ada.id).await.unwrap()[..] else {
        panic!("one title")
    };
    let receiver = w.receiver();
    receiver.dismiss(w.ada.id, listed.id).await.unwrap();
    w.receive(&den, &[stopped(nameless, ago(2), 9)]).await;
    assert_eq!(w.stops().await, []);
    assert_eq!(w.events().await, []);
}

/// Of a long evening's positions, one row of each title is remembered.
#[tokio::test]
async fn the_events_of_replaced_positions_are_forgotten() {
    let w = world!();
    let den = w.linked("Den").await;
    for hours in (1..6).rev() {
        let both = [1, 2].map(|n| stopped(movie(n), ago(hours), 6 - hours));
        w.receive(&den, &both).await;
    }
    assert_eq!(w.events().await.len(), 2);
    assert_eq!(w.stops().await.len(), 2);
}
