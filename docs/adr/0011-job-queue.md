# ADR 0011: The job queue is a PostgreSQL table claimed with SKIP LOCKED

- Status: accepted
- Date: 2026-10-24
- Issue: #12 (records the verdict taken in #5)

## Context

Some work must not run inside a request: imports that resolve hundreds of
titles against rate-limited providers, and the hourly refresh of catalog snapshots. It has to survive restarts,
retry with backoff, and never run twice at once, on a deployment that is
usually one API process and one database.

## Decision

- **A `jobs` table** ([`core/src/entity/job.rs`](../../core/src/entity/job.rs))
  holds each job's type, JSON payload, status, attempts, `max_attempts` and
  `run_at`.
- **The runner** ([`core/src/jobs/runner.rs`](../../core/src/jobs/runner.rs))
  runs inside the API process. Every poll it claims a batch of due jobs with
  `SELECT … FOR UPDATE SKIP LOCKED`, so any number of runners never share a
  job; a failure is rescheduled with exponential backoff (30 s doubling,
  capped at an hour) until `max_attempts`, then marked failed. A job left
  `running` by a crashed process is reclaimed after a long lease. A run
  that only waits for a rate limit, or hands on its turn, spends no attempt,
  and one that made progress gives the job all its attempts back.
- Enqueueing is an insert in the caller's transaction, so a job exists if
  and only if the change that needed it committed.
- Admins see and retry jobs through `/api/v1/admin/jobs`.
- **Notifications are not jobs.** They were, until #180. They wait in a table
  of their own, `notification_outbox`
  ([`core/src/notifications/outbox.rs`](../../core/src/notifications/outbox.rs)),
  written in the causing change's transaction like a job, under a unique key
  that makes a repeated event queue nothing. The runner makes a delivery pass
  after each poll. A job is the wrong shape for them: they never expire,
  those waiting for one user fold into one message, a whole channel waits when
  its server is down, and an attempt cut short is safe to repeat after two
  minutes rather than after a job's long lease.

## Alternatives rejected

- **An external broker (Redis + a queue library, RabbitMQ, NATS).** Another
  service to deploy, secure and back up, and a second source of truth that
  can disagree with the database: a job enqueued for a transaction that
  rolled back, or lost when the broker restarts. Nothing in Stacks needs the
  throughput.
- **A crate built on the same idea (apalis, sqlxmq, graphile-worker
  ports).** They would add their own schema and runtime conventions for a
  runner that is a few hundred lines and fully tested here.
- **`tokio::spawn` in the request.** Lost on restart, unbounded, and
  invisible to operators.

## Consequences

- `core/tests/jobs.rs` covers concurrent claimers, due-only claiming,
  reclaiming abandoned runs and admin retries against PostgreSQL.
- Running more than one API replica is safe for the queue; the in-memory rate
  limiter is the part that is per process (docs/DEPLOY.md).
