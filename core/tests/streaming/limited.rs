//! Anime lookups while a provider refuses to answer any more for now.

use stacks_core::entity::enums::{HeldReason, JobStatus};
use stacks_core::entity::job;
use stacks_core::media::Provider;

use super::anime::{PART_2, SHOW, split_in_two};
use super::titles::{entry, weekly};
use super::*;
use crate::streaming_world as world;

#[tokio::test]
async fn a_rate_limit_ends_the_lookups_until_it_has_passed() {
    let w = world!();
    split_in_two(&w);
    let other = 7;
    w.providers
        .add_show(other, "Other", vec![(1, weekly(1, 12, "2020-01-05"))]);
    w.providers
        .add_entries(vec![entry(70, "Other", ("2020-01-05", "2020-03-22"), 12)]);
    let den = w.linked("Den").await;
    w.receive(
        &den,
        &[
            finished(episode(tmdb(SHOW), 3, 13), ago(9)),
            finished(episode(tmdb(other), 1, 1), ago(8)),
        ],
    )
    .await;
    // Each play queued a job for its season, and either does both.
    w.sql("DELETE FROM jobs WHERE id <> (SELECT id FROM jobs ORDER BY id DESC LIMIT 1)")
        .await;
    let asked = |of: Provider| {
        let asked = w.providers.with(|t| t.asked.get(of.as_str()).copied());
        asked.unwrap_or_default()
    };
    let limit = Duration::from_secs(900);
    w.providers
        .with(|t| t.limited = Some((Provider::AniList, limit)));
    let before = Utc::now();
    w.run_jobs().await;
    // The first season's details and episodes, then AniList refuses, and the
    // other season is not begun.
    assert_eq!((asked(Provider::Tmdb), asked(Provider::AniList)), (2, 1));
    assert_eq!(w.reasons().await, [HeldReason::Waiting; 2]);
    let job = job::Entity::find().one(&w.t.db).await.unwrap().unwrap();
    assert_eq!((job.status, job.attempts), (JobStatus::Pending, 0));
    let waits = job.run_at.to_utc() - before;
    let about = TimeDelta::seconds(890)..TimeDelta::seconds(930);
    assert!(about.contains(&waits), "{waits}");
    // It is not run before that.
    w.run_jobs().await;
    assert_eq!((asked(Provider::Tmdb), asked(Provider::AniList)), (2, 1));

    // An entry whose show is looked for comes first, and ends it as well.
    let part = w.fetch(Provider::AniList, 16498).await;
    w.log(&part, PlayBatch::Episodes(vec![(1, 1)]), None).await;
    w.send().await;
    let so_far = asked(Provider::AniList);
    w.run_jobs().await;
    assert_eq!(asked(Provider::Tmdb), 2);
    assert_eq!(asked(Provider::AniList), so_far + 1);

    w.providers.with(|t| t.limited = None);
    w.sql("UPDATE jobs SET run_at = now() WHERE status = 'pending'")
        .await;
    w.run_jobs().await;
    assert!(w.reasons().await.is_empty());
    assert_eq!(w.tally_of(Provider::AniList, PART_2).await, (1, 0));
    assert_eq!(w.tally_of(Provider::AniList, 70).await, (1, 0));
}
