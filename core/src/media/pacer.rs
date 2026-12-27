//! The one rate limiter each metadata provider has.
//!
//! A [`Limiter`] owns a provider's whole request budget. The adapter's `call`
//! envelope takes a [`Slot`] for every request it sends, whoever asks and
//! whichever client sends it, so nothing else keeps a rate of its own.
//!
//! - **The budget** is at most so many requests in any trailing window, which
//!   no way of counting windows on the provider's side can exceed.
//! - **It adapts.** It starts at the configured rate and follows what the
//!   provider reports ([`Limiter::observe`]). A refusal
//!   ([`Limiter::refused`]) stops every request until the provider's own
//!   deadline and slows the rate; each clean window after it wins some back.
//! - **People go first.** An [`Interactive`](Priority::Interactive) request
//!   goes before every waiting [`Background`](Priority::Background) one.
//!   Background requests are spread evenly and leave a little of the budget
//!   free, so a page rarely waits; after [`STREAK`] requests overtook a
//!   waiting background one, it gets its turn.
//!
//! Time is read through [`tokio::time::Instant`], so tests can drive it with
//! a paused clock.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::provider::RateSettings;

/// Who a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Priority {
    /// A person is waiting for the answer.
    Interactive,
    /// A job: an import or a refresh.
    Background,
}

/// How many interactive requests may overtake a waiting background one.
const STREAK: u32 = 4;

/// The share of the rate kept after a refusal.
const SLOWDOWN: f64 = 0.75;

/// The share of the rate a clean window wins back.
const RECOVERY: f64 = 0.1;

/// The slowest a limiter gets on refusals alone.
const SLOWEST: f64 = 0.25;

/// The longest pause after a refusal that names none.
const MAX_UNNAMED_PAUSE: Duration = Duration::from_secs(300);

/// A pause at least this long is worth telling a person about; anything
/// shorter is the ordinary spacing between requests.
const NOTICEABLE: Duration = Duration::from_secs(5);

/// The rate-limit headers of one response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Reported {
    /// Requests allowed per window.
    pub limit: Option<u32>,
    /// Requests left in the provider's current window.
    pub remaining: Option<u32>,
}

/// A provider's adaptive, priority-aware request budget.
pub(super) struct Limiter {
    state: Mutex<State>,
    /// Signalled whenever a waiter may have to look again.
    changed: Notify,
}

#[derive(Debug, Clone)]
struct State {
    /// The window requests are counted over.
    per: Duration,
    /// The rate the provider allows, as far as is known.
    ceiling: u32,
    /// The share of `ceiling` in use, below 1 after a refusal.
    share: f64,
    /// When `share` last changed.
    adjusted: Instant,
    /// When each request of the trailing window went out, oldest first.
    sent: VecDeque<(Instant, u64)>,
    last_background: Option<Instant>,
    /// Nothing goes out before this.
    blocked_until: Option<Instant>,
    /// Refusals since a request last succeeded.
    refusals: u32,
    interactive: VecDeque<u64>,
    background: VecDeque<u64>,
    /// Interactive requests sent since a background one, while one waited.
    streak: u32,
    next_id: u64,
}

impl State {
    /// Requests allowed per window right now.
    fn limit(&self) -> usize {
        let limit = (f64::from(self.ceiling) * self.share).floor();
        // At least 1, at most `ceiling`, which is a `u32`.
        (limit as usize).max(1)
    }

    /// Forget what the clock has passed, and win back rate for each clean
    /// window since the last change.
    fn advance(&mut self, now: Instant) {
        while let Some((at, _)) = self.sent.front()
            && *at + self.per <= now
        {
            self.sent.pop_front();
        }
        if self.blocked_until.is_some_and(|t| t <= now) {
            self.blocked_until = None;
        }
        while self.share < 1.0 && self.adjusted + self.per <= now {
            self.share = (self.share + RECOVERY).min(1.0);
            self.adjusted += self.per;
        }
    }

    /// When the next request of `priority` may go, were it next in line.
    fn earliest(&self, now: Instant, priority: Priority) -> Instant {
        let limit = self.limit();
        // A background request whose turn has come after a streak goes on an
        // interactive one's terms, or a busy page could starve it.
        let (limit, spaced) = match priority {
            Priority::Background if self.streak < STREAK => {
                let own = limit - limit / 10;
                let gap = self.per.div_f64(own as f64);
                (own, self.last_background.map(|at| at + gap))
            }
            _ => (limit, None),
        };
        let window = self
            .sent
            .len()
            .checked_sub(limit)
            .and_then(|i| self.sent.get(i))
            .map(|(at, _)| *at + self.per);
        [window, spaced, self.blocked_until]
            .into_iter()
            .flatten()
            .fold(now, Instant::max)
    }

    /// Which queue goes next.
    fn turn(&self) -> Priority {
        if self.interactive.is_empty() || (self.streak >= STREAK && !self.background.is_empty()) {
            Priority::Background
        } else {
            Priority::Interactive
        }
    }

    fn queue(&mut self, priority: Priority) -> &mut VecDeque<u64> {
        match priority {
            Priority::Interactive => &mut self.interactive,
            Priority::Background => &mut self.background,
        }
    }

    /// Send one request of `priority` at `at`.
    fn send(&mut self, at: Instant, priority: Priority, id: u64) {
        self.sent.push_back((at, id));
        match priority {
            Priority::Background => {
                self.last_background = Some(at);
                self.streak = 0;
            }
            Priority::Interactive if self.background.is_empty() => self.streak = 0,
            Priority::Interactive => self.streak += 1,
        }
    }

    /// Whether `id` is the next request to go.
    fn is_next(&self, id: u64) -> bool {
        let queue = match self.turn() {
            Priority::Interactive => &self.interactive,
            Priority::Background => &self.background,
        };
        queue.front() == Some(&id)
    }

    /// When the waiting request `id` goes, if nothing else arrives: the
    /// queue is played forward on a copy.
    fn projected(&self, now: Instant, id: u64) -> Instant {
        let mut s = self.clone();
        let mut at = now;
        loop {
            let priority = s.turn();
            at = s.earliest(at, priority);
            let Some(next) = s.queue(priority).pop_front() else {
                return at;
            };
            if next == id {
                return at;
            }
            s.advance(at);
            s.send(at, priority, next);
        }
    }
}

impl Limiter {
    pub(super) fn new(rate: RateSettings) -> Self {
        Self {
            state: Mutex::new(State {
                per: rate.per,
                ceiling: rate.max_requests.max(1),
                share: 1.0,
                adjusted: Instant::now(),
                sent: VecDeque::new(),
                last_background: None,
                blocked_until: None,
                refusals: 0,
                interactive: VecDeque::new(),
                background: VecDeque::new(),
                streak: 0,
                next_id: 0,
            }),
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // Every update leaves the state consistent before anything in it can
        // panic, so a poisoned lock is still usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait for this request's turn, for at most `patience`. A turn further
    /// away than that is refused with how long it would take, as soon as
    /// that is known. The returned [`Slot`] gives the request back when
    /// dropped unless it is [`used`](Slot::used), and dropping this future
    /// leaves the queue.
    pub(super) async fn acquire(
        &self,
        priority: Priority,
        patience: Duration,
    ) -> Result<Slot<'_>, Duration> {
        let start = Instant::now();
        let waiter = {
            let mut s = self.lock();
            let id = s.next_id;
            s.next_id += 1;
            s.queue(priority).push_back(id);
            Waiter {
                limiter: self,
                priority,
                id,
            }
        };
        loop {
            // Listening before looking: a change in between is not missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();

            let now = Instant::now();
            let ready = {
                let mut s = self.lock();
                s.advance(now);
                if s.is_next(waiter.id) && s.earliest(now, priority) <= now {
                    s.send(now, priority, waiter.id);
                    let id = waiter.id;
                    drop(s);
                    // Leaves the queue, and wakes the next in it.
                    drop(waiter);
                    return Ok(Slot {
                        limiter: self,
                        id,
                        used: false,
                    });
                }
                s.projected(now, waiter.id)
            };
            if ready.duration_since(start) > patience {
                return Err(ready.duration_since(now));
            }
            tokio::select! {
                () = changed => {}
                // One whose time has come but whose turn has not is woken by
                // the one ahead of it.
                () = tokio::time::sleep_until(ready), if ready > now => {}
            }
        }
    }

    /// Follow the rate a response reports.
    pub(super) fn observe(&self, reported: Reported) {
        let now = Instant::now();
        let mut s = self.lock();
        s.advance(now);
        if let Some(limit) = reported.limit {
            s.ceiling = limit.max(1);
        }
        if let Some(remaining) = reported.remaining {
            // Fewer left than our own count says: someone else (another
            // process, or this one before a restart) spent the rest.
            // A few are only requests that left our window and not yet its:
            // counting them again would slow us for nothing.
            let spent = s.ceiling.saturating_sub(remaining) as usize;
            let slack = s.ceiling as usize / 10;
            let missing = spent
                .checked_sub(s.sent.len())
                .filter(|missing| *missing > slack);
            for _ in 0..missing.unwrap_or(0) {
                let id = s.next_id;
                s.next_id += 1;
                s.sent.push_back((now, id));
            }
        }
        drop(s);
        self.changed.notify_waiters();
    }

    /// A request was answered, with anything but a refusal.
    pub(super) fn accepted(&self) {
        self.lock().refusals = 0;
    }

    /// The provider refused a request for the rate: send nothing for
    /// `retry_after`, or for a window (doubling while refusals go on) when it
    /// names no time, and then go slower. Returns how long that is.
    pub(super) fn refused(&self, retry_after: Option<Duration>) -> Duration {
        let now = Instant::now();
        let mut s = self.lock();
        s.advance(now);
        let until = match (s.blocked_until, retry_after) {
            // Already on its way when an earlier one was refused: it says
            // nothing new about the rate, only perhaps a later deadline.
            (Some(until), named) => until.max(now + named.unwrap_or_default()),
            (None, named) => {
                // One refused again after waiting asks for more patience, not
                // for a slower rate.
                if s.refusals == 0 {
                    s.share = (s.share * SLOWDOWN).max(SLOWEST);
                }
                let doubled = s.per * 2u32.pow(s.refusals.min(8));
                s.refusals = s.refusals.saturating_add(1);
                now + named.unwrap_or(doubled.min(MAX_UNNAMED_PAUSE))
            }
        };
        s.blocked_until = Some(until);
        s.adjusted = until;
        // The provider's deadline is when it counts afresh.
        s.sent.clear();
        drop(s);
        self.changed.notify_waiters();
        until.duration_since(now)
    }

    /// How long a background request would have to wait now, when that is
    /// long enough to tell a person about.
    pub(super) fn pause(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut s = self.lock();
        s.advance(now);
        let wait = s.earliest(now, Priority::Background).duration_since(now);
        (wait >= NOTICEABLE).then_some(wait)
    }
}

/// A place in the queue, given up when dropped.
struct Waiter<'a> {
    limiter: &'a Limiter,
    priority: Priority,
    id: u64,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let id = self.id;
        self.limiter
            .lock()
            .queue(self.priority)
            .retain(|w| *w != id);
        self.limiter.changed.notify_waiters();
    }
}

/// One request's place in the budget. Dropped without [`used`](Slot::used),
/// it is given back.
pub(super) struct Slot<'a> {
    limiter: &'a Limiter,
    id: u64,
    used: bool,
}

impl Slot<'_> {
    /// The request this slot was taken for is being sent: keep it.
    pub(super) fn used(mut self) {
        self.used = true;
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if !self.used {
            let id = self.id;
            self.limiter.lock().sent.retain(|(_, sent)| *sent != id);
            self.limiter.changed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests;
