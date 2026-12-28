//! Where the caller can resume: on the title, in up next, and cleared.

use std::sync::Arc;

use super::support::metadata::{BREAKING_BAD, FIGHT_CLUB};
use super::support::{Credentials, Env, TestUser};
use super::{all_pages, entry_url, get, refused};
use api::library::{ResumePosition, UpNextItem};
use api::page::Page;
use kynos::http::StatusCode;
use sea_orm::ActiveValue::Set;
use sea_orm::EntityTrait;
use stacks_core::entity::enums::Role;
use stacks_core::entity::resume_position;
use stacks_core::media::{MediaId, MediaService, catalog};
use uuid::Uuid;

/// Stop `user` ten minutes into a title of the catalog, as a Beam server does.
async fn stop(env: &Env, user: &TestUser, reference: &str, episode: Option<(i32, i32)>) {
    let db = &env.db.db;
    let id = MediaId::parse(reference).unwrap();
    let titles = MediaService::new(db.clone(), Arc::new(env.metadata.clone()));
    let title = titles.ensure_in_catalog(&id).await.unwrap();
    let episode_id = match episode {
        Some((season, number)) => {
            let episode = catalog::ensure_episode(db, title.id, season, number).await;
            Some(episode.unwrap().id)
        }
        None => None,
    };
    let row = resume_position::ActiveModel {
        id: Set(Uuid::now_v7()),
        user_id: Set(user.id()),
        media_id: Set(title.id),
        episode_id: Set(episode_id),
        position_ms: Set(Some(600_000)),
        duration_ms: Set(Some(1_980_000)),
        changed_at: Set(stacks_core::db::now()),
        ..Default::default()
    };
    resume_position::Entity::insert(row)
        .exec_without_returning(db)
        .await
        .unwrap();
}

pub(super) async fn resume_positions(env: &Env) {
    let client = env.client();
    let ada = env.user(Role::User).await;
    let eve = env.user(Role::User).await;
    let of = |reference: &str| format!("/api/v1/titles/{reference}/resume-positions");
    let unknown: Page<ResumePosition> = get(&client, &ada, &of("tmdb:movie:987654")).await;
    assert_eq!(unknown.items, []);

    stop(env, &ada, FIGHT_CLUB, None).await;
    stop(env, &ada, BREAKING_BAD, Some((1, 2))).await;
    stop(env, &ada, BREAKING_BAD, Some((1, 1))).await;
    let movie: Page<ResumePosition> = get(&client, &ada, &of(FIGHT_CLUB)).await;
    let [film] = &movie.items[..] else {
        panic!("one position")
    };
    assert_eq!((film.season, film.episode), (None, None));
    assert_eq!(
        (film.position_ms, film.duration_ms),
        (600_000, Some(1_980_000))
    );
    let show: Vec<ResumePosition> = all_pages(&client, &ada, &of(BREAKING_BAD), 1).await;
    let episodes: Vec<_> = show.iter().map(|p| (p.season, p.episode)).collect();
    assert_eq!(episodes, [(Some(1), Some(1)), (Some(1), Some(2))]);

    // The last one they stopped in, of each title.
    let next: Vec<UpNextItem> = all_pages(&client, &ada, "/api/v1/up-next", 1).await;
    let shape: Vec<_> = next
        .iter()
        .map(|i| (i.title.reference.to_string(), i.episode, i.aired))
        .collect();
    assert_eq!(
        shape,
        [
            (BREAKING_BAD.to_owned(), Some(1), true),
            (FIGHT_CLUB.to_owned(), None, true)
        ]
    );
    assert_eq!(next[1].position.as_ref(), Some(film));
    client
        .get(&entry_url(FIGHT_CLUB))
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let hers: Page<ResumePosition> = get(&client, &eve, &of(FIGHT_CLUB)).await;
    assert_eq!(hers.items, []);
    let url = format!("/api/v1/resume-positions/{}", film.id);
    let not_found = async |user| {
        let (status, slug) = (StatusCode::NOT_FOUND, "resume-position-not-found");
        refused(&client, user, "delete", &url, None, status, slug).await;
    };
    not_found(&eve).await;
    client
        .delete(&url)
        .session(&ada)
        .send()
        .await
        .assert_status(StatusCode::NO_CONTENT);
    not_found(&ada).await;
    let movie: Page<ResumePosition> = get(&client, &ada, &of(FIGHT_CLUB)).await;
    assert_eq!(movie.items, []);
    client.assert_conformance();
}

#[tokio::test]
async fn a_position_is_listed_until_it_is_cleared() {
    let Some(env) = Env::new().await else { return };
    resume_positions(&env).await;
}
