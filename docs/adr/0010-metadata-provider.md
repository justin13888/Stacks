# ADR 0010: Metadata through cameo, behind a resilient `MetadataProvider`

- Status: accepted
- Date: 2026-10-24
- Issue: #12 (records the verdict taken in #7)

## Context

Titles, seasons, episodes, search and discovery come from TMDB and AniList.
The maintainer: "cameo implementation may fail for any reason (e.g. untested
edge cases and internet API changes). any code calling cameo must have
robust error-handling."

The prototype called cameo (a 0.1-era git revision) with no timeouts,
retries or rate limits, turned every upstream error into a 500, sent AniList
ids to TMDB, and kept no local copy, so the library went blank whenever a
provider was down.

## Decision

- **cameo** (0.2 from crates.io when this was decided; now 0.5, pinned to
  its release commit until 0.5.0 is on crates.io; `default-features =
  false`, `tmdb` + `anilist`) is the client. Its `cache` feature stays off:
  the snapshot below is the durable cache. cameo generates its TMDB client
  and reads a sparse TMDB reply leniently (a `null` list is empty, a missing
  title `""`); the adapter refuses a details reply that names no title, so a
  stored snapshot is never blanked (`core/tests/cameo_tmdb.rs`).
- **A Stacks trait, `MetadataProvider`**
  ([`core/src/media/provider.rs`](../../core/src/media/provider.rs)) speaks
  only Stacks types. Its adapter, `CameoProvider`, and `mapping.rs` are the
  only code that may name `cameo::` types; a test in
  `core/tests/metadata_fault_injection.rs` enforces it. Services
  depend on the trait, so tests substitute a fake and the fault-injection
  suite drives the real adapter against wiremock.
- **Every call is bounded and classified.** Per-attempt connect and request
  timeouts (`WW_METADATA_CONNECT_TIMEOUT_SECS`,
  `WW_METADATA_REQUEST_TIMEOUT_SECS`), a 25 s deadline over retries, bounded
  retries, one rate limiter per provider (below), and a circuit breaker per provider (five consecutive health
  failures open it; a probe after the cooldown closes it). Failures become a
  `MetadataErrorKind` (`not_found`, `rate_limited` with its Retry-After,
  `unavailable`, `bad_upstream_response`, `misconfigured`, `unsupported`),
  are counted in `stacks_metadata_errors_total{provider, operation, class}`
  and logged, and map to RFC 9457 problems (404, 503 with `Retry-After`,
  502/503 `upstream-*`). Nothing is `?`'d into a 500.
- **One limiter per provider owns its budget** (amended for #178;
  [`core/src/media/pacer.rs`](../../core/src/media/pacer.rs)). Every request
  takes a slot from it in one place, the `call` envelope
  (`core/src/media/provider/call.rs`), which also does all waiting and
  retrying: cameo's own limiter and retries are switched off, so one cameo
  call is one request, and Stacks' own AniList queries spend the same budget.
  The providers differ only in their settings (TMDB 40 per 10 s, AniList 30
  per minute to start with).
  - It counts requests in a trailing window, starts at the configured rate
    and follows `X-RateLimit-Limit` and `X-RateLimit-Remaining`. A 429 stops
    all requests until `Retry-After` (or `X-RateLimit-Reset`; without either,
    one window, doubling) and lowers the rate by a quarter; each clean window
    wins a tenth back. cameo passes on only a refusal's `Retry-After`, so the
    other headers are read from Stacks' own queries, one of which follows
    every AniList detail call.
  - A request a person waits for goes before a job's. Jobs use
    `MetadataProvider::background`, which spreads its requests evenly, leaves
    a tenth of the budget free, and gets a turn after four requests overtook
    it. A person's request waits at most the 25 s deadline and is then
    `rate_limited`; a job's waits up to five minutes, and past that its job
    comes back when the limit allows, without spending an attempt.
  - An import hands its turn on after five minutes, so notifications and
    other imports are not held up for the hours a long list takes.
  - The limiter is in memory, one per process. Several API replicas behind
    one address each count for themselves and meet through refusals.
- **The catalog snapshot is the fallback.** Every tracked title has a
  `media` row (plus seasons and episodes). A read that cannot reach the
  provider serves the snapshot marked `stale`, listings name the failed
  provider in `degraded`, and the web app shows a stale banner. The hourly
  `metadata_refresh` job refreshes snapshots with backoff per title. While
  one provider limits it, it goes on with the other's titles, then comes
  back when the limit has passed, within the hour.
- **Provider-correct routing.** AniList titles never go to TMDB; operations a
  provider cannot do (a movie's seasons, an airing feed on TMDB) are
  `unsupported` without a request. AniList lists no seasons, so an AniList
  show has one, season 1, of episodes `1..=N`: its total, else the episode
  before the next to air, else an empty season (`core/src/media/anilist.rs`).
- **cameo does what it can; Stacks asks AniList only for the rest.** Titles,
  romaji, MAL-id lookups, recommendations and the airing feed (cameo's
  AniList discover builder) all go through cameo, as do the regional-drama
  feeds (its TMDB discover builder). cameo's details carry no
  `nextAiringEpisode`, so Stacks sends its own AniList GraphQL for it (and
  the MAL id, in the same request) on a detail call, and for an AniList
  show's episode count. The cast and crew are in that request too: cameo's
  credits call walks up to 20 pages, each a request the limiter would not
  see. TMDB's credits come from cameo, in one request after the details. A
  title is served without its credits when only they fail, and its snapshot
  keeps the ones it had. Each such gap is tracked as an issue in the cameo
  repository and named where it is worked around.
- **Anime seasons are matched from live data** (added for #223;
  [`core/src/media/anime_match.rs`](../../core/src/media/anime_match.rs)).
  TMDB has an anime as one show with seasons, AniList as one entry per season
  or part, and no mapping file is bundled or fetched. The show's entries are
  listed from an AniList id linked to it, or from a search under exactly its
  title, and then along AniList's sequel and prequel links, with Stacks' own
  query. An episode is in the entry whose run holds its air date, give or take
  a day for time zones, and only when that is the one entry that fits and the
  entry has as many episodes as fall in it. Two shows under one title, two
  entries airing on one date, a missing date or a count that differs leave it
  unmatched: the likeliest is never picked. The result is stored per season
  (`anime_seasons`) and checked again whenever the title is refreshed. A
  provider that fails leaves what was known, or leaves the season waiting.
  An episode TMDB does not list yet waits for another check, except within an
  hour of the last one, when it counts as unplaced. The links are followed for
  at most 20 rounds; a show that goes on past that is never matched.
- **Base URLs are configurable** (`WW_TMDB_BASE_URL`, `WW_ANILIST_BASE_URL`)
  so the composed e2e suite can serve fixtures and break the upstreams on
  purpose.

## Alternatives rejected

- **Call TMDB and AniList directly.** cameo already models both APIs,
  unifies their result types and owns retries; re-implementing that is more
  code to keep current with two upstream APIs. The trait keeps the option
  open if cameo stalls.
- **Fail hard without a snapshot.** Cheaper, but makes the user's own data
  unreadable during someone else's outage, which contradicts "never lose
  data" in spirit.
- **Cache responses with cameo's `cache` feature.** It adds a SQLite cache
  file beside the database (at decision time its `libsqlite3-sys` also
  collided with sqlx's; that no longer holds); the snapshot is a better
  fallback because it is what the user tracked, not whatever was fetched
  last.
- **A shared external cache (Redis).** Another service to run for a
  single-user or family deployment, with no gain over the snapshot table.

## Consequences

- `core/tests/metadata_fault_injection.rs` covers 500s, 429s, timeouts,
  explicit nulls and malformed JSON on every call path; the e2e drills
  (docs/QA.md) repeat TMDB-down and AniList-429 on the composed stack.
- `/readyz` reports each provider's circuit but never goes unready because
  of one: the library still serves.
