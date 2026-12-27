use futures::FutureExt;

use super::Priority::{Background, Interactive};
use super::*;

const MINUTE: Duration = Duration::from_secs(60);

fn limiter(max_requests: u32, per: Duration) -> Limiter {
    Limiter::new(RateSettings { max_requests, per })
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

async fn send(l: &Limiter, priority: Priority) {
    l.acquire(priority, Duration::MAX)
        .await
        .expect("no bound")
        .used();
}

/// How many whole seconds away the next slot is, without taking it.
fn next_wait(l: &Limiter, priority: Priority) -> u64 {
    match l.acquire(priority, Duration::ZERO).now_or_never() {
        Some(Ok(_slot)) => 0,
        Some(Err(wait)) => wait.as_secs_f64().round() as u64,
        None => unreachable!("a zero bound never sleeps"),
    }
}

/// How many requests go out in the next `span`, sent one after another.
async fn sent_within(l: &Limiter, priority: Priority, span: Duration) -> usize {
    let mut n = 0;
    let _ = tokio::time::timeout(span, async {
        loop {
            send(l, priority).await;
            n += 1;
        }
    })
    .await;
    n
}

#[tokio::test(start_paused = true)]
async fn no_window_ever_holds_more_than_the_limit() {
    let l = limiter(30, MINUTE);
    let start = Instant::now();
    for _ in 0..30 {
        send(&l, Interactive).await;
    }
    assert_eq!(start.elapsed(), Duration::ZERO, "a burst up to the limit");
    // A refilling bucket would let one more go every two seconds.
    assert_eq!(next_wait(&l, Interactive), 60);
    send(&l, Interactive).await;
    assert_eq!(start.elapsed(), MINUTE);
}

#[tokio::test(start_paused = true)]
async fn background_requests_are_spread_and_leave_room_for_people() {
    let l = limiter(30, MINUTE);
    // One at once, then 27 a minute.
    assert_eq!(sent_within(&l, Background, secs(59)).await, 27);
    for _ in 0..3 {
        assert_eq!(next_wait(&l, Interactive), 0);
        send(&l, Interactive).await;
    }
    assert!(next_wait(&l, Interactive) > 0, "the budget is spent");
}

#[tokio::test(start_paused = true)]
async fn a_person_goes_before_waiting_background_requests() {
    let l = limiter(1, secs(10));
    send(&l, Interactive).await;
    let order = Mutex::new(Vec::new());
    let one = |priority, name: &'static str| {
        let (l, order) = (&l, &order);
        async move {
            send(l, priority).await;
            order.lock().unwrap().push(name);
        }
    };
    futures::join!(
        one(Background, "job 1"),
        one(Background, "job 2"),
        one(Interactive, "person"),
    );
    assert_eq!(order.into_inner().unwrap(), ["person", "job 1", "job 2"]);
}

#[tokio::test(start_paused = true)]
async fn people_do_not_starve_background_requests() {
    let l = limiter(1, secs(1));
    send(&l, Interactive).await;
    let sent = std::cell::Cell::new(0);
    let people = futures::future::join_all((0..20).map(|_| async {
        send(&l, Interactive).await;
        sent.set(sent.get() + 1);
    }));
    let job = async {
        send(&l, Background).await;
        sent.get()
    };
    let (_, overtaken_by) = futures::join!(people, job);
    assert_eq!(overtaken_by, STREAK);
}

#[tokio::test(start_paused = true)]
async fn it_follows_a_reported_limit_down_and_up() {
    let l = limiter(90, MINUTE);
    l.observe(Reported {
        limit: Some(30),
        remaining: None,
    });
    assert_eq!(sent_within(&l, Interactive, secs(59)).await, 30);
    tokio::time::advance(MINUTE).await;
    l.observe(Reported {
        limit: Some(60),
        remaining: None,
    });
    assert_eq!(sent_within(&l, Interactive, secs(59)).await, 60);
}

/// The provider counts requests this process did not send.
#[tokio::test(start_paused = true)]
async fn it_follows_a_reported_remainder() {
    let l = limiter(30, MINUTE);
    send(&l, Interactive).await;
    l.observe(Reported {
        limit: Some(30),
        remaining: Some(2),
    });
    assert_eq!(sent_within(&l, Interactive, secs(59)).await, 2);
    // A remainder our own count explains, or nearly, changes nothing.
    tokio::time::advance(MINUTE).await;
    send(&l, Interactive).await;
    l.observe(Reported {
        limit: Some(30),
        remaining: Some(26),
    });
    assert_eq!(sent_within(&l, Interactive, secs(59)).await, 29);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_stops_everything_until_its_deadline_then_slows_and_recovers() {
    let l = limiter(20, secs(10));
    send(&l, Background).await;
    assert_eq!(l.pause(), None);
    assert_eq!(l.refused(Some(secs(42))), secs(42));
    assert_eq!(l.pause(), Some(secs(42)));
    for priority in [Interactive, Background] {
        assert_eq!(next_wait(&l, priority), 42, "{priority:?}");
    }
    tokio::time::advance(secs(42)).await;
    l.accepted();
    assert_eq!(l.pause(), None);
    assert_eq!(l.lock().limit(), 15, "three quarters of 20");
    // A clean window wins back a tenth, up to the whole rate and no more.
    for limit in [17, 19, 20, 20] {
        tokio::time::advance(secs(10)).await;
        l.lock().advance(Instant::now());
        assert_eq!(l.lock().limit(), limit);
    }
}

#[tokio::test(start_paused = true)]
async fn refusals_of_one_burst_slow_the_rate_once() {
    let l = limiter(20, secs(10));
    for _ in 0..5 {
        l.refused(Some(secs(3)));
    }
    assert_eq!(l.lock().limit(), 15);
    assert_eq!(next_wait(&l, Interactive), 3);
    // A later deadline is kept, whichever request brings it.
    l.refused(Some(secs(8)));
    l.refused(Some(secs(1)));
    assert_eq!(next_wait(&l, Interactive), 8);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_naming_no_time_waits_a_window_then_doubles() {
    let l = limiter(20, secs(10));
    for want in [10, 20, 40, 80, 160, 300, 300] {
        assert_eq!(l.refused(None), secs(want));
        // Others already on their way do not stretch it.
        l.refused(None);
        assert_eq!(next_wait(&l, Interactive), want);
        tokio::time::advance(secs(want)).await;
    }
    l.accepted();
    assert_eq!(l.refused(None), secs(10), "an answer starts afresh");
}

/// A waiter learns of a deadline set after it began to wait.
#[tokio::test(start_paused = true)]
async fn a_refusal_turns_away_a_waiter_it_puts_beyond_its_patience() {
    let l = limiter(1, secs(10));
    send(&l, Interactive).await;
    let refuse = async {
        tokio::time::sleep(secs(1)).await;
        l.refused(Some(secs(100)));
    };
    let waiter = async { l.acquire(Interactive, secs(20)).await.map(Slot::used) };
    let (waited, ()) = futures::join!(waiter, refuse);
    assert_eq!(waited, Err(secs(100)));
}

#[tokio::test(start_paused = true)]
async fn a_waiter_cancelled_mid_wait_leaves_the_queue() {
    let l = limiter(1, secs(10));
    send(&l, Interactive).await;
    let cancelled = tokio::time::timeout(secs(1), l.acquire(Interactive, Duration::MAX));
    assert!(cancelled.await.is_err(), "the wait outlasts the timeout");
    assert_eq!(next_wait(&l, Interactive), 9, "not one behind it, 19s away");
}

#[tokio::test(start_paused = true)]
async fn a_slot_dropped_unused_is_given_back() {
    let l = limiter(1, secs(10));
    drop(l.acquire(Interactive, Duration::MAX).await.expect("first"));
    assert_eq!(next_wait(&l, Interactive), 0);
    send(&l, Interactive).await;
    assert_eq!(next_wait(&l, Interactive), 10);
}

#[tokio::test(start_paused = true)]
async fn a_slot_beyond_the_bound_is_refused_without_reserving() {
    let l = limiter(1, secs(10));
    send(&l, Interactive).await;
    let refused = l.acquire(Interactive, secs(5)).await;
    assert!(refused.is_err(), "a slot 10s away is beyond a 5s bound");
    assert_eq!(next_wait(&l, Interactive), 10, "the queue did not grow");
    tokio::time::advance(secs(10)).await;
    assert_eq!(next_wait(&l, Interactive), 0);
}
