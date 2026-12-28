# ADR 0006: The error model

- Status: accepted
- Date: 2026-10-23
- Issue: #6

## Context

Under Salvo every module hand-wrote its HTTP mapping, errors were a
Stacks-specific `{ "error": { "code", "message" } }` envelope, the document
listed responses by hand (and missed most of them), and malformed JSON was a
500. A client could neither tell failures apart reliably nor trust the
document to say which ones an operation can produce.

## Decision

### RFC 9457 everywhere

Every error is an `application/problem+json` document: `type` (a URI naming
the class of failure), `title`, `status`, `detail` (a sentence for a human),
and occasionally a header such as `Retry-After`. A client branches on
`status` and `type`, never on `detail`.

- Stacks' own types are `https://github.com/justin13888/Stacks/blob/master/docs/adr/0006-error-model.md#<slug>`,
  so each one links to its entry below (`api::problem::BASE`).
- What Beam servers call answers with the types the
  [link protocol](../peer-protocol.md#problems) names, because both
  servers have to know them.
- Failures kynos itself detects carry `type: about:blank`: an unparseable
  path, query or header parameter (400), a malformed JSON body (400), a body
  that does not match its schema (422, with an `errors` list of JSON
  Pointers), an unsupported media type (415), a body over its limit (413),
  a body that sent nothing for 30 seconds (408, since kynos 0.5),
  an `Accept-Encoding` refusing every coding (406), a missing or invalid
  credential (401, with `WWW-Authenticate`), a cross-site unsafe request
  (403), and the rate limit (429, with `Retry-After` and `X-RateLimit-*`).

### One error type per operation

Each operation returns `Result<_, E>` where `E` is a
`#[derive(ApiError)]` type declaring exactly the statuses that operation can
produce; failures many operations share (`Internal`, `TitleNotFound`,
`Upstream`, `InvalidCursor`) are held with `#[problem(transparent)]`. There
is no catch-all error type and no hand-written response list, so the
document cannot advertise a status an operation never sends: every area's
suite asserts that each declared response was observed
(`assert_declared_responses_covered`) and that each observed response
matched its declaration (`assert_conformance`).

### What a problem may say

A problem says only what the request determined. Database and provider
failures are logged where they happen (with the call site) and answered
with a fixed sentence; nothing from a SQL error, a stack trace or an
upstream body reaches a client.

## Problem types

### internal

500. Stacks failed in a way the client could not have caused (most often the
database). The cause is in the server log, not the response. Retrying may
help if the cause was transient.

### invalid-cursor

400. The `cursor` was not one this server issued (or was issued for another
listing or sort). Restart from the first page.

### title-not-found

404. The title reference names nothing the metadata provider has, or a
provider cannot serve this part of it (a movie has no seasons, an AniList show
no season but its first).

### upstream-unavailable

503. The metadata provider (TMDB or AniList) is unreachable, timing out,
answering with 5xx, or its circuit breaker is open, and no stored snapshot
could stand in. Try again later.

### upstream-rate-limited

503 with `Retry-After`. The metadata provider is rate-limiting Stacks. Wait
that many seconds.

### upstream-invalid-response

502. The metadata provider answered with something Stacks cannot use
(malformed JSON, an explicit `null` in a required field, GraphQL errors).
Retrying may help once the provider recovers.

### upstream-misconfigured

502. The metadata provider refused Stacks' request itself: an invalid or
revoked TMDB key (401/403), or another 4xx. Every operation that reads the
provider answers this the same way, and a search that degrades names the
failure's class as `misconfigured`. Retrying will not help; an operator has
to fix the configuration (`WW_TMDB_API_KEY`).

### account-deactivated

403. The credential is genuine, but an administrator deactivated the
account. Signing in again will not help.

### administrator-required

403. The operation administers the deployment, and the caller's account is
not an administrator's.

### credential-store-unavailable

403. The credential could not be checked because the credential store
(PostgreSQL) failed. Not a statement about the credential: retry. (kynos
0.5 can answer a 503 for this,
[getkono/kynos#993](https://github.com/getkono/kynos/issues/993); moving to
it is not yet done, see ADR 0004.)

### sign-in-failed

400. The sign-in could not be completed: the `state` is unknown, expired or
already used, the callback's `iss` names another issuer, the identity provider
refused the code, or the id_token failed verification. With a client key
(ADR 0004), also: the callback has no `iss`, or the provider issued a token
not bound with DPoP. Start a new sign-in.

### identity-provider-unavailable

502. The identity provider could not be reached or answered unusably
(discovery, key set or token endpoint). With a client key (ADR 0004), also:
the provider refused the pushed authorization request, or its metadata lacks
something the strict sign-in needs. The API log says which; the last two need
an operator to fix the client's registration or the configuration.

### session-not-found

404. The caller has no session with that id.

### invalid-display-name

422. A display name must not be blank.

### database-unavailable

503 (`/readyz`). PostgreSQL did not answer.

### migrations-pending

503 (`/readyz`). The database schema is behind this release.

### entry-not-found

404. The title is not live in the caller's library (it was never added, or
it is in the trash).

### list-not-found

404. The caller has no list with that id (or none in the trash, for a
restore).

### list-item-not-found

404. The title, or the `after`/`before` anchor, is not in the list.

### invalid-list

422. A list needs a non-blank name and a usable filter, and only a smart
list has a filter.

### already-in-list

409. The title is already in the list.

### not-a-manual-list

422. A smart list's titles come from its filter; items cannot be added to
it.

### invalid-placement

422. `after` and `before` must name one gap of the list, and not the item
being moved.

### tag-not-found

404. The caller has no tag with that id.

### tag-name-taken

409. The caller already has a tag with that name.

### invalid-tag

422. A tag needs a non-blank name, and a colour is `#RRGGBB`.

### trashed-entry-not-found

404. The title is not in the caller's trash, so there is nothing to
restore.

### entry-live

409. The title is in the caller's library rather than its trash, so there
is nothing to restore; the entry is left as it is.

### entry-exists

412. A `putLibraryEntry` sent with `If-None-Match: *` only adds, and the
title is already in the caller's library; the entry is left exactly as it
was (a title in the trash counts as absent and is brought back).

### watch-run-not-found

404. The library entry has no watch run with that number.

### episode-not-found

404. The show has no episode with that season and number.

### wrong-play-kind

422. The play does not fit the title: episodes were logged for a movie, or
a movie play for a show.

### run-dates-out-of-order

422. The dates would put a watch run out of order: it would finish before
it started, or a rewatch would start before the run it follows finished.
Dates are compared only as far as both are known, so "2019" is not before
"June 2019". Nothing is changed.

### play-not-found

404. The caller has no play with that id.

### resume-position-not-found

404. The caller has no resume position with that id, or it was cleared.

### play-already-voided

409. The play was voided already; `restorePlay` brings it back.

### play-not-voided

409. The play is not voided, so there is nothing to restore.

### invalid-date-range

422. A calendar's `to` must be on or after its `from`, and at most 62 days
after it.

### import-not-found

404. The caller has no import with that id.

### import-item-not-found

404. The import has no row with that number.

### import-item-not-resolvable

409. The row cannot take that decision as it stands: a match, or setting it
aside, needs a row the import has read; including it needs one that was set
aside; and choosing a side needs one with a title. `detail` names the row
and what it is. A row whose status or media type Stacks cannot read takes no
match at all, and `detail` says what the file gives.

### import-finding-not-found

404. The import has no unexpected part with that number.

### import-closed

409. The import is adopted or discarded, so nothing in it can change.

### import-not-adoptable

409. The import has no plan to adopt (it is not read yet, it failed, or it
was discarded), or its `readiness` still lists something to decide. `detail`
says which.

### import-plan-outdated

409. The caller's library changed on a title after the import's plan was made.
Nothing was applied; those rows are planned again, with `refreshed` set, and
adopting can be asked for again.

### unreadable-import

422. The file is not what its `source` says, or not the whole of it: that
source's parser refused it. A manga list, and a list with pages missing, are
refused too. `detail` says why.

### unreadable-backup

422. The file given to `restoreBackup` is not a Stacks backup: not JSON, no
`format`, or not a valid document of its version.

### unsupported-backup-version

422. The backup was written by a newer Stacks, in a format version this
server cannot read. Restore it on that version or later.

### invalid-backup

422. The backup reads, but contradicts itself: a reference to a title it
does not hold, or a value out of range (such as a score).

### user-not-found

404. No account has that id.

### cannot-change-own-account

409. An administrator cannot demote or deactivate their own account, so a
deployment always keeps one administrator who can sign in.

### cannot-purge-own-account

409. An administrator cannot permanently delete their own account.

### user-not-deactivated

409. An account is purged only once it is deactivated; deactivate it first.

### purge-not-confirmed

422. The purge's `confirm` parameter is not the account's id.

### job-not-found

404. No background job has that id.

### job-not-retryable

409. Only a failed job can be retried; this one is still queued, running,
or done.

### link-not-configured

404 (`getLinkKey`). The administrator gave this server no link key
(`WW_LINK_KEY`), so there is no public key to read.

### connection-not-found

404. The caller has no link with a Beam server under that id.

### unmatched-not-found

404. The caller has nothing unmatched from a Beam server under that id. It may
have been matched or dismissed since it was listed.

### wrong-title-kind

422. A movie from a Beam server cannot be matched to a show, nor a show to a
movie. An episode the chosen show does not have is an `episode-not-found`.

### beam-server-not-found

404. The administrator connected no Beam server whose key has that
fingerprint.

### pairing-refused

404. The code Beam sent the browser with is unknown, expired or used. Start
again in Beam.

### already-connected

409. The caller has an active link with that Beam server. End it before making
another.

### beam-server-unavailable

502. The Beam server could not be reached, refused this server's signature, or
answered unusably. The API log says which. The code is not lost: try again
until it expires.

## Alternatives rejected

- **A Stacks-specific error envelope.** Every HTTP client and generator
  understands RFC 9457, and kynos's own rejections already use it; a second
  shape would mean two error decoders.
- **One error enum per area.** Simpler to write, but every operation in the
  area would then declare every status any of them can produce, which
  generated clients turn into dead branches, and which the coverage
  assertion rightly refuses.

## Consequences

- Adding a failure means adding a variant to that operation's error type and
  an entry here; the suites fail until a test produces it.
- orval types each operation's error responses as a union narrowed by
  `status`, and the problem `type` of a Stacks failure is a literal there.
