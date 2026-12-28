//! Which title a linked server means, and what is held.

use sea_orm::{ColumnTrait, QueryFilter};
use stacks_core::entity::enums::{BeamEventOutcome, HeldReason};
use stacks_core::media::catalog;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::streaming_world as world;

#[tokio::test]
async fn a_title_new_to_the_catalog_is_added_whether_or_not_its_provider_answers() {
    let w = world!();
    let den = w.linked("Den").await;
    w.receive(&den, &[finished(movie(550), ago(1))]).await;
    let added = placeholder(&w, MediaKind::Movie, 550).await.unwrap();
    assert_eq!(w.tally(&added).await, (1, 0));

    // A provider that says there is no such title is believed.
    let nothing = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
            "status_code": 34, "status_message": "not found", "success": false,
        })))
        .mount(&nothing)
        .await;
    w.receiver_with(&nothing.uri())
        .receive(&den, vec![finished(movie(551), ago(1))])
        .await
        .unwrap();
    assert!(placeholder(&w, MediaKind::Movie, 551).await.is_none());
    let held = beam_event::Entity::find()
        .filter(beam_event::Column::Outcome.eq(BeamEventOutcome::Held))
        .one(&w.t.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.held_reason, Some(HeldReason::NoMatch));
}

/// Another id of a title, as its provider gave it.
async fn also_known_as(w: &World, media: &media::Model, provider: &str, id: &str) {
    let kind = media.kind.as_str();
    w.sql(&format!(
        "INSERT INTO media_refs (media_id, provider, kind, external_id) \
         VALUES ('{}', '{provider}', '{kind}', '{id}')",
        media.id
    ))
    .await;
}

#[tokio::test]
async fn only_an_exact_id_matches_and_the_rest_is_held_whole() {
    let w = world!();
    let den = w.linked("Den").await;
    let db = &w.t.db;
    let (one, two) = (common::movie(db, 1).await, common::movie(db, 2).await);
    also_known_as(&w, &one, "imdb", "tt0000001").await;
    also_known_as(&w, &two, "imdb", "tt0000002").await;
    let ids = |tmdb, imdb: &str| Title::Movie {
        ids: TitleIds {
            tmdb,
            imdb: Some(imdb.into()),
            ..TitleIds::default()
        },
    };
    w.receive(&den, &[finished(ids(None, "tt0000001"), ago(1))])
        .await;
    assert_eq!(w.tally(&one).await, (1, 0));

    let nowhere = finished(ids(None, "tt0000009"), ago(1));
    let torn = finished(ids(Some(1), "tt0000002"), ago(1));
    let undone = unwatched(
        Title::Movie {
            ids: TitleIds::default(),
        },
        ago(1),
    );
    w.receive(&den, &[nowhere.clone(), torn.clone(), undone.clone()])
        .await;
    w.receive(&den, std::slice::from_ref(&torn)).await;
    let held: Vec<_> = w
        .events()
        .await
        .into_iter()
        .filter_map(|e| {
            let change: WatchChange = serde_json::from_value(e.held?).unwrap();
            Some((change, e.held_reason.unwrap()))
        })
        .collect();
    assert_eq!(
        held,
        [
            (nowhere, HeldReason::NoMatch),
            (torn, HeldReason::SeveralMatches),
            (undone, HeldReason::NoMatch),
        ]
    );
    assert_eq!(w.tally(&two).await, (0, 0));
}

#[tokio::test]
async fn an_episode_numbered_in_another_way_is_held() {
    let w = world!();
    let den = w.linked("Den").await;
    let db = &w.t.db;
    let mut snapshot = common::snapshot(MediaKind::Show, 0, "Shingeki no Kyojin");
    snapshot.id = "anilist:show:16498".parse_id();
    snapshot.episode_count = Some(25);
    let anime = catalog::upsert_snapshot(db, &snapshot).await.unwrap();
    let anilist = || TitleIds {
        anilist: Some(16498),
        ..TitleIds::default()
    };
    w.receive(
        &den,
        &[
            finished(episode(anilist(), 1, 25), ago(9)),
            finished(episode(anilist(), 1, 26), ago(8)),
            finished(episode(anilist(), 2, 1), ago(7)),
        ],
    )
    .await;
    assert_eq!(w.tally(&anime).await, (1, 0));

    // The dates differ by more than a time zone.
    let show = common::show(db, 7).await;
    for number in [1, 2] {
        let known = catalog::ensure_episode(db, show.id, 1, number)
            .await
            .unwrap();
        w.sql(&format!(
            "UPDATE episodes SET air_date = '2020-01-10' WHERE id = '{}'",
            known.id
        ))
        .await;
    }
    let dated = |number, day| {
        let air_date = chrono::NaiveDate::from_ymd_opt(2020, 1, day);
        let title = Title::Episode {
            show: tmdb(7),
            season: 1,
            number,
            air_date,
        };
        finished(title, ago(5))
    };
    w.receive(&den, &[dated(1, 11), dated(2, 17)]).await;
    assert_eq!(w.tally(&show).await, (1, 0));
    let reasons: Vec<_> = w
        .events()
        .await
        .iter()
        .filter_map(|e| e.held_reason)
        .collect();
    assert_eq!(reasons, [HeldReason::Numbering; 3]);
}

/// A title that is in the catalog twice, from TMDB and from AniList, is the
/// one the user tracks.
#[tokio::test]
async fn of_two_rows_for_one_title_the_users_own_is_meant() {
    let w = world!();
    let den = w.linked("Den").await;
    let db = &w.t.db;
    let by_tmdb = common::movie(db, 1).await;
    let mut snapshot = common::snapshot(MediaKind::Movie, 0, "Kimi no Na wa.");
    snapshot.id = "anilist:movie:21519".parse_id();
    let by_anilist = catalog::upsert_snapshot(db, &snapshot).await.unwrap();
    let both = || Title::Movie {
        ids: TitleIds {
            tmdb: Some(1),
            anilist: Some(21519),
            ..TitleIds::default()
        },
    };
    w.log(&by_anilist, PlayBatch::Movie, Some(ago(900))).await;
    w.receive(&den, &[finished(both(), ago(90))]).await;
    assert_eq!(w.tally(&by_anilist).await, (2, 0));
    assert_eq!(w.tally(&by_tmdb).await, (0, 0));

    // With neither in the library, TMDB's is.
    w.library.delete(w.ada.id, by_anilist.id).await.unwrap();
    w.receive(&den, &[finished(both(), ago(50))]).await;
    assert_eq!(w.tally(&by_tmdb).await, (0, 0), "deleted, not elsewhere");
    let eve = common::user(db).await;
    w.sql(&format!(
        "UPDATE beam_links SET user_id = '{}' WHERE id = '{}'",
        eve.id, den.id
    ))
    .await;
    let den = beam_link::Entity::find_by_id(den.id).one(db).await;
    w.receive(&den.unwrap().unwrap(), &[finished(both(), ago(40))])
        .await;
    assert!(w.library.entry(eve.id, by_tmdb.id).await.unwrap().is_some());
}

trait ParseId {
    fn parse_id(&self) -> stacks_core::media::MediaId;
}

impl ParseId for str {
    fn parse_id(&self) -> stacks_core::media::MediaId {
        stacks_core::media::MediaId::parse(self).unwrap()
    }
}
