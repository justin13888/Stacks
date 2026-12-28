//! How long a failure is waited out, which one a check does not end, a room
//! the bot was removed from, and the job runner that makes the passes.

use stacks_core::jobs::{JobContext, JobRunner};
use stacks_core::media::{CameoProvider, ProviderSettings};

use super::*;

#[tokio::test]
async fn a_rate_limit_is_waited_out_as_long_as_it_says() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    hs.state().send_failing =
        Some(error(429, "M_LIMIT_EXCEEDED").insert_header("retry-after", "300"));
    assert_eq!(s.pass().await, 0);
    hs.state().send_failing = None;
    let asked = hs.state().requests.len();
    s.later(TimeDelta::seconds(290));
    assert_eq!(s.pass().await, 0);
    assert_eq!(hs.state().requests.len(), asked, "left alone meanwhile");
    s.later(TimeDelta::seconds(20));
    assert_eq!(s.pass().await, 1);
    assert_eq!(hs.messages().len(), 1);
}

/// A server in trouble names its time too, though the account still answers.
#[tokio::test]
async fn a_failing_server_is_waited_out_as_long_as_it_says() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    hs.state().send_failing = Some(error(503, "M_UNKNOWN").insert_header("retry-after", "300"));
    assert_eq!(s.pass().await, 0);
    assert_eq!(s.channels.health(ChannelType::Matrix).up, Some(true));
    hs.state().send_failing = None;
    let asked = hs.state().requests.len();
    s.later(TimeDelta::seconds(290));
    assert_eq!(s.pass().await, 0);
    assert_eq!(hs.state().requests.len(), asked, "left alone meanwhile");
    s.later(TimeDelta::seconds(20));
    assert_eq!(s.pass().await, 1);
}

/// A mail server that lets Stacks connect and then refuses to take mail
/// passes every check: that ends neither the failure nor its backoff.
#[tokio::test]
async fn a_refusal_only_sending_runs_into_is_backed_off_from() {
    let mail = MailServer::start().await;
    mail.state().unwelcoming = true;
    let Some(mut s) = Stacks::new(None, Some(mail.config(PASSWORD))).await else {
        return;
    };
    s.dispatcher.check_all(s.now).await;
    assert_eq!(s.channels.health(ChannelType::Email).up, Some(true));
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    let mut attempts = Vec::new();
    for tick in 0..30 {
        assert_eq!(s.pass().await, 0);
        let health = s.channels.health(ChannelType::Email);
        assert_eq!(health.up, Some(false), "tick {tick}");
        assert!(health.error.unwrap().contains("530"));
        attempts.push(s.batches().await[0].attempts);
        // A little over a minute, so that a wait of whole minutes is over.
        s.later(TimeDelta::seconds(65));
    }
    // After 30 seconds, then 1, 2, 4 and 8 minutes.
    let attempted_at = |n| attempts.iter().position(|a| *a == n).unwrap();
    let ticks: Vec<usize> = (1..=5).map(attempted_at).collect();
    assert_eq!(ticks, [0, 1, 2, 4, 8]);
    assert!(attempts[29] <= 6, "{attempts:?}");

    // The next message is tried, and gets through once the server lets it:
    // only that says the channel is back.
    let bob = common::listener(s.db()).await;
    s.raise(bob.id, 1).await;
    assert_eq!(s.pass().await, 0);
    assert_eq!(s.batches().await.len(), 2);
    mail.state().unwelcoming = false;
    s.later(TimeDelta::hours(1));
    assert_eq!(s.pass().await, 2);
    assert_eq!(s.channels.health(ChannelType::Email).up, Some(true));
}

/// Users the bot can write to again only in another room: they left, and the
/// bot was removed after them (it still reads that they left), or they were
/// there when it was removed.
#[tokio::test]
async fn a_room_the_bot_was_removed_from_is_replaced_once() {
    let hs = Homeserver::start().await;
    let Some(mut s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    assert_eq!(s.pass().await, 1);
    for (n, membership) in [(1, "leave"), (2, "join")] {
        {
            let mut state = hs.state();
            let room = state.rooms.last_mut().unwrap();
            room.membership = membership;
            room.bot = Bot::Left;
        }
        s.raise(ada, n + 1).await;
        s.later(TimeDelta::seconds(10));
        assert_eq!(s.pass().await, 1, "{membership}");
        let state = hs.state();
        assert_eq!(state.rooms.len(), n as usize + 1);
        assert_eq!(state.rooms.last().unwrap().messages.len(), 1);
    }

    // A user who takes no invitation back would take none to a new room.
    {
        let mut state = hs.state();
        state.rooms.last_mut().unwrap().membership = "leave";
        state.invites_refused = true;
    }
    s.raise(ada, 4).await;
    s.later(TimeDelta::seconds(10));
    assert_eq!(s.pass().await, 0);
    assert_eq!(hs.state().rooms.len(), 3);
    let backlog = outbox::backlog(s.db(), ChannelType::Matrix).await.unwrap();
    assert!(backlog.last_error.unwrap().contains("invite a user"));
}

/// Nothing else sends: the runner checks the channels when it starts, and
/// makes a pass after each poll.
#[tokio::test]
async fn the_job_runner_checks_the_channels_and_then_delivers() {
    let hs = Homeserver::start().await;
    let Some(s) = Stacks::new(Some(hs.config()), None).await else {
        return;
    };
    let metadata = CameoProvider::new("unused", &ProviderSettings::default()).unwrap();
    let ctx = JobContext::new(s.db().clone(), Arc::new(metadata)).with_channels(s.channels.clone());
    let shutdown = CancellationToken::new();
    let runner = JobRunner::new(ctx).run(Duration::from_millis(50), shutdown.clone());
    let running = tokio::spawn(runner);
    let until = async |what: &str, done: &dyn Fn() -> bool| {
        for _ in 0..400 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what} never happened");
    };

    // With nothing to send, a pass leaves the channel alone.
    until("the check at startup", &|| {
        s.channels.health(ChannelType::Matrix).up == Some(true)
    })
    .await;
    let ada = s.ada().await;
    s.raise(ada, 1).await;
    until("a delivery", &|| hs.messages().len() == 1).await;
    // The homeserver has the message before the runner records that it was
    // sent, and a runner stopped in between keeps it to send again.
    for _ in 0..400 {
        if s.waiting(ChannelType::Matrix).await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the runner stops on shutdown")
        .unwrap();
    assert_eq!(s.waiting(ChannelType::Matrix).await, 0);
}
