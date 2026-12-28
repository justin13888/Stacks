# The Stacks backup format

A Stacks backup is one JSON document that holds everything an account owns.
Restoring it into an empty account gives back the same data: the same rows,
with the same ids and timestamps. This page describes the document and how to
restore it. [`backup-format.schema.json`](backup-format.schema.json) is its
JSON Schema (draft 2020-12). That schema is generated from the Rust types in
[`core/src/import_export/backup/format.rs`](../core/src/import_export/backup/format.rs)
with `mise run gen:backup-schema`, and `cargo test` fails when the committed copy
is stale.

## Taking a backup

Settings → Backup & export downloads one. The operation is `exportBackup`
(`GET /api/v1/exports/backup`), and it needs a signed-in session.

A backup holds no credentials. Keep it private all the same: it is
everything the account watched, with its notes.

It leaves out the account's links with Beam servers. A link is a credential
between two servers, and only the two that made it can use it. After restoring
on another server, connect the accounts again, from Beam.

## The document

```jsonc
{
  "format": "stacks-backup",        // always this
  "format_version": 6,              // this page describes version 6
  "exported_at": "2026-10-20T18:00:00Z",
  "generator": "stacks 0.1.0",
  "user": { "id": "…", "display_name": "Ada", "email": "…",
            "oidc_issuer": "…", "oidc_subject": "…", "created_at": "…" },
  "settings": { "score_format": "point_10" },   // users.settings, as stored
  "titles": [ … ],
  "entries": [ … ],
  "lists": [ … ],
  "tags": [ … ],
  "blocklist": [ … ],
  "notifications": [ … ],
  "choices": [ … ],
  "positions": [ … ]
}
```

| Member | What it holds |
| --- | --- |
| `titles` | Every title an entry, list item, blocklist row, choice or resume position refers to. A title has its catalog `id` from the server the backup came from, its `name` and `kind`, and every external id it is known by in `refs`. Exactly one ref is `primary`: the public id (`tmdb:movie:550`, `anilist:show:21`). The others link the same title across providers (`mal`, `imdb`, `tvdb`). |
| `entries` | Every library entry. Soft-deleted ones are included, with `deleted_at` set. An entry has its `runs`, its `events` and its `tags`. |
| `entries[].runs` | Each watch-through, with its dates and their precision (`day`, `month` or `year`). Run 1 is the first watch. A run has every `play`, and voided plays are included with `voided_at` set. A play names its episode by `season` and `number`. A movie play has no episode. |
| `entries[].events` | The entry's append-only event log, oldest first. `before` and `after` are the rows as they were stored, so they keep the members that the release which wrote them had. |
| `lists` | Lists, soft-deleted ones included. Items are in list order, and each has its `position` (a fractional-index key, compared bytewise). A smart list has its `filter`: where its titles come from (`sort`: a discovery feed, or `library`) and the criteria they pass (kinds, genres, categories, years, statuses, tags, the provider's rating and the user's own score). Its `tag` members are tag ids; one the document's `tags` lacks names a tag deleted before the backup was taken, and matches nothing. |
| `tags`, `entries[].tags` | Tags, and the entries each one is assigned to. |
| `blocklist` | The titles the user never wants suggested. |
| `notifications` | One switch per event the user has ever switched (`new_episode`, `import_completed`), with whether it is `enabled`. Where they are sent is not the user's to keep: the administrator configures the channels and the identity provider names the addresses. |
| `choices` | What the user decided about titles from Beam servers that matched nothing exactly. Each names the title by the id the server gave it (`provider`, `kind`, `external_id`) and, for a show, the episode it starts with (`from`). `target` is the title it is, with the episode there that `from` is; no `target` means the user dismissed it. Later episodes of the season follow the choice, up to where another one begins. |
| `positions` | Where the user can resume a movie or an episode, as linked Beam servers said, whether or not the title has an entry: `position_ms` and, where known, the `duration_ms` of the file. `changed_at` is when they stopped there. A position that was cleared (finished, unwatched or cleared by hand) stays, without a `position_ms`, so that an older one does not come back. |

The catalog's metadata is not included: no overviews, posters, seasons or
episode titles. The refs are enough to find each title again, and a restore
fetches the rest in the background. The catalog is shared by every account
on the server, so a restore only reads the refs to find a title: it never
writes a link from a backup. A title it adds gets its other ids from its
provider when the refresh job fetches it.

## Restoring

Settings → Import restores one, after a preview. The operation is
`restoreBackup` (`POST /api/v1/imports/backup?mode=merge&dry_run=true`, with
the document as the multipart field `file`), and it needs a signed-in session.
It answers
with a report: how many titles were matched in the catalog or created, a
tally for every kind of row (`inserted`, `updated`, `unchanged`, `skipped`),
each entry's outcome, the notification channels an older backup held
(`left_out_channels`), and warnings for anything that could not be restored
as it was.

The restore procedure:

1. **Dry run first.** Send the backup with `dry_run=true`. The server does
   the whole restore inside a transaction, reports it, and rolls it back.
   The report is exactly what the real run would do.
2. **Restore.** Send it again without `dry_run`. The restore is one
   transaction: it applies everything or nothing. A failure part-way
   through leaves the account as it was.
3. **Read what was left out.** Users no longer make notification channels, so
   none in an older backup is restored: `left_out_channels` names each.
   What they were subscribed to is switched on.
4. **Let the catalog fill in.** A title the server did not have is created
   with only its name and ids, never fetched. The hourly `metadata_refresh`
   job fetches never-fetched titles first. Until then the library shows it
   by name.

Restoring the same backup twice is harmless: the second run finds every
row and adds nothing.

### Modes

`mode` says what happens to rows the account already has. A row is the
same row when it has the same id. Ids are also matched by their natural
key: an entry by its title, a run by its number, a tag by its name, a
list item by its title, a blocklist row by its title, a notification switch
by its event, a choice by the title and episode it starts with, and a resume position by its
movie or episode.

| Mode | An existing row | Plays, events, tag assignments |
| --- | --- | --- |
| `merge` (default) | An incoming value fills a field that is empty locally: a score, notes, a run date, a tag colour or a list description. A field that is set on both sides keeps the local value. | Unioned. A play the backup has voided is voided here too, unless this account restored it after that void. |
| `skip` | Left untouched, with everything under it. | Added only under rows the restore adds. |
| `overwrite` | The backup's values replace the local ones. | Unioned. |

A resume position has a rule of its own: in `merge` and `overwrite` the one with
the newest `changed_at` wins, and a time in the future counts as the time of the
restore. `skip` keeps the one that is there. Then a position older than the last
time its title was watched is cleared, as it is everywhere else.

No mode deletes anything or un-voids a play. Every change a restore makes
to a row that already existed is written to that entry's event log, so
history shows it like any other edit.

### Ids

Each row keeps the id it has in the backup, unless that id is already taken
by another row on this server. That happens when you restore into a second
account on the server the backup came from. A row with a taken id gets a
new id, and every reference to it follows, including the ids inside event
payloads and the tags a smart list's filter names. A later restore of the same backup still finds these rows: a play
by its run, episode and logging time, an event by its kind and time, and a
list by its name and creation time.

A play's `import_id` is kept only when that import belongs to the restoring
account. Otherwise the play keeps its `import` source and loses the link.

A play that came from a linked Beam server has the source `beam` and nothing
else about the link, which stays with the server that made it. A restored one
therefore counts as Stacks' own: unwatching the title in Beam later does not
undo it. Likewise, a resume position does not say which server it came from.
Plays from Beam that match no title yet are not in the document.

### Versions

A newer Stacks can always read an older backup. Each older `format_version`
is upgraded one version at a time by explicit migrations in
[`core/src/import_export/backup/upgrade.rs`](../core/src/import_export/backup/upgrade.rs).
A backup with a newer `format_version` than the server knows is refused
with a 422 `unsupported-backup-version`. Restore it with a newer Stacks.

| Version | Written by | Notes |
| --- | --- | --- |
| 0 | pre-release builds (`{"version": 1, "entries": […]}`) | One row per live entry: status, score and the first run's dates. Upgrades to version 1 with those fields. Its `progress` count named no episodes, so it is dropped. |
| 1 | development builds before Stacks 0.1.0 | A smart list's `filter` is any object. Upgrades to version 2 keeping the members version 1 defined (`media_type`, `genre`, `year_min`, `year_max`, `status`, `score_min`, `score_max`, `sort`) and dropping the rest, which never narrowed a list. A filter that is not an object is unreadable. |
| 2 | Stacks 0.1.0 | The filter is typed, and gains `category`, `tag`, `user_score_min`, `user_score_max` and the `library` source. Has `notification_channels`, each with its subscriptions, and `secrets_included`. Upgrades to version 3 with a switch on for each event an enabled channel was subscribed to; the channels are left out and reported. |
| 3 | Stacks 0.2.0 candidates | `notifications` replaces `notification_channels`, and nothing in the document is a secret. Upgrades to version 4 unchanged. |
| 4 | development builds after Stacks 0.2.0-rc.2 | A play's `source` may be `beam`. Upgrades to version 5 with no `choices`. |
| 5 | development builds after Stacks 0.2.0-rc.2 | `choices` is new. Upgrades to version 6 with no `positions`. |
| 6 | Later versions | This page. `positions` is new. |

### Refusals

| Status | Problem type | When |
| --- | --- | --- |
| 422 | `unreadable-backup` | Not JSON, no `"format": "stacks-backup"`, or not a valid document of its version. |
| 422 | `unsupported-backup-version` | Written by a newer Stacks. |
| 422 | `invalid-backup` | The document contradicts itself, or breaks a rule the database holds every row to. Examples: an entry that names a title the document lacks, a score outside 0–100, a run date without its precision, a blank list or tag name, a list filter its own rules refuse (bounds out of range or out of order, an unknown status or category) or that names another account's tag, an `import_id` on a play whose source is not `import`, a resume position of a show without its episode, or settings that no release would write. |
| 413 | | Larger than the deployment's import size limit (`WW_IMPORT_MAX_BYTES`). |

Nothing is written in any of these cases.

## The CSV export

`GET /api/v1/exports/csv` (`exportCsv`) writes one row per live library
entry, for spreadsheets. The columns are `title`, `name`, `kind`,
`category`, `status`, `score`, `favourite`, `progress` (episodes in the
current run), `episodes`, `plays`, `rewatches`, `started_on` and
`completed_on` (the current run's dates), `first_watched_at`,
`last_watched_at`, `tags`, `notes`, `added_at` and `updated_at`. The CSV is
lossy by design and cannot be imported. Use the backup to move data
between servers.

## Importing from MyAnimeList, MyDramaList and TMDB

`POST /api/v1/imports` (`createImport`) accepts other trackers' exports. It
checks the file, keeps the original, and queues a background job that matches
its rows. The library does not change: the result is a plan, read with
`getImport`, that its owner goes over and then adopts. A file that is not a whole
list of movies and shows is refused with the reason: one of an unknown shape, a manga
list (one holding a title with a manga's fields or media type), or one that
says it has pages the file lacks. Several pages supplied together are fine.

| `source` | File |
| --- | --- |
| `mal_xml` | MyAnimeList's own export (`animelist_*.xml`), after `gunzip`. |
| `mal_json` | MyAnimeList API v2's anime list (`GET /v2/users/{user}/animelist?fields=list_status,num_episodes,media_type,start_date`): one page, an array of pages, or the bare `data` array. |
| `tmdb_json` | TMDB account lists: an object keyed by `rated/movies`, `rated/tv`, `watchlist/movies`, `watchlist/tv`, `favorite/movies` and `favorite/tv`, each holding that endpoint's v3 or v4 response page (or an array of pages). A response page on its own also works, as does the plain `[{"tmdb_id", "title", "media_type", "status", "rating"}]` array. |
| `mdl_paste` | A MyDramaList list copied off its page, `https://mydramalist.com/dramalist/<username>`: see [below](#a-pasted-mydramalist-list). |

From MAL, the importer reads the status, the score (MAL's 0 means no
score), the episodes watched, and the start and finish dates. A date keeps
its precision: `2024-05-00` is May 2024, and `0000-00-00` is no date. It
also reads the rewatch count, whether a rewatch is under way, the comments,
and the tags. From TMDB, a rated title is `completed` with its rating as the
score, a watchlisted one is `planning`, and a favourite gets the favourite
flag.

Every part of the file ends in exactly one of three groups:

- **mapped:** Stacks used it, or it is a known field that says nothing (an
  empty `my_storage`);
- **`no_place`:** the source is known to write it, and Stacks has no place for
  it (MAL's priority, TMDB's overview);
- **`unexpected`:** Stacks does not know the field, or cannot read its value: a
  date that is no date, a score past 10, more than 10,000 episodes, 1,000
  rewatches or 200 tags on one title, a tag name of more than 100 characters,
  or a TMDB list contradicting another about a title.

`GET /api/v1/imports/{id}/findings` (`listImportFindings`) lists the last two
with where each is and what it says, from the upload on. Nothing is defaulted
or cut short: an unexpected value is left out of its row, and one unexpected
tag leaves the row its other tags. A row whose status
cannot be read, or a TMDB row whose media type cannot, is `failed` rather than
planned with a guess, and cannot be matched by hand either; add that title to
the library yourself.

### A pasted MyDramaList list

MyDramaList has no export, so `mdl_paste` reads what selecting the whole of a
list's page and copying it gives. The file is that text (UTF-8), or a JSON
object of what the clipboard held, `{"text": "…", "html": "…"}`. The text is
what is read. The HTML is optional and only gives the titles their
MyDramaList ids, which its links have. A title whose link cannot be told from
another's has no id: links are not paired with rows by their order.

The list is what lies between the line `# Title Status Country Year Type Score
Progress Notes` and the page's footer (`© Copyright … All rights reserved.`);
the page around it is ignored. Inside, every cell is used or listed as
`unexpected`. Line endings, spacing, blank lines and whether a row's cells
share a line make no difference. A copy without that header or footer, or with a row
number missing, is refused (422 `unreadable-import`).

- A row listed twice under different numbers is one row; `source.numbers` has
  both. Rows that differ in anything stay apart.
- A score of `0.0` is no score, and a total of `?` or a year of `0000` is not
  known.
- Watching, Completed, On Hold, Dropped and Plan to Watch are Stacks'
  statuses. **Undecided** and **Not Interested** are not: `lists` names them,
  and `place_list` says once for each whether its titles join the library as
  planned, go on the blocklist, or are set aside. A title of a list that goes
  on the blocklist changes nothing in the library, and one that is in the
  library is only blocked when its `blocklist` field is set to `file`.
- A title **completed with none of its episodes watched** (`0/16`) keeps its
  status and score, and no episode is logged. Its `episode_note` is
  `none_watched`; `mark_watched` logs all of them, for every such row or the
  ones named.
- A **later season** that MyDramaList lists as its own title and TMDB files
  under the show is never matched on its own. Once it is matched by hand, its
  `episode_note` is `later_season`: its status, score and notes are used, and
  its episodes are not logged, since they are not season 1's. That is told
  from a number at the end of its name or a later year, so it can be wrong:
  `first_season` says so for the rows named, and logs their episodes.

### Matching

Each row is matched to a title in this order:

1. an external id the catalog already links (MAL, IMDb, TVDB). Only a
   provider writes these links, so they hold for every account;
2. the user's own earlier match of the same MAL id, from one of their
   earlier imports. A MyDramaList title is the same by its MyDramaList id, or,
   when either copy had none, by its name, year, country and type;
3. a TMDB id, which names the title outright;
4. AniList's own link to the MAL id;
5. a title search, scored by title similarity and by agreement on the
   year, the kind and the episode count. A result matches when it scores at
   least 0.88 and no other result comes within 0.03 of it. A MyDramaList row
   is searched for on TMDB, its country counts too, and it is never matched
   to a title of another country or type, or more than a year apart.

Each row says how its title was found (`match_method`) and how certain that
is. One without a title is kept as `unmatched`, together with its best
candidates; a search match scoring below 0.95 keeps its candidates too. A row
matched by search or by hand is remembered for that user only, so their next
import of that title matches on its own; another account's rows are never
matched by it.

### The plan

Once every row is read the import is `planned`, and each matched row has a
`plan`: the library's values, the file's, the `result`, and in `fields` each
field they differ on with whose value is used.

- What the library lacks, the file fills in.
- Where both say something, that is a conflict and the library wins. A file
  that is only further along (12 episodes to the library's 5) is one too.
- A title in the trash stays there, untouched, unless its `trash` field is set
  to `file`.
- A date that would leave the first run finished before it started is never
  used, whichever side was chosen.

These change the plan, and nothing else. Every choice is stored:

| Request | Effect |
| --- | --- |
| `PATCH /api/v1/imports/{id}/items/{row}` | Matches the row to `title`, whatever it was before. |
| `PATCH /api/v1/imports/{id}/items` | Decides about `rows`, or every row that applies: `set_aside`, `include`, `use` a `side` for some `fields`, `reset`, `place_list` or `mark_watched`. |
| `PATCH /api/v1/imports/{id}/findings` | Acknowledges unexpected parts: `numbers`, or all. |
| `DELETE /api/v1/imports/{id}` | Discards the import. It stays listed. |

`POST /api/v1/imports/{id}/adoptions` (`adoptImport`) applies the plan in one
transaction. `readiness` says what it still waits for: every row needs a title
or to be set aside, rows of one title have to be reduced to one, every list
that is no Stacks status needs a choice, and every
unexpected part has to be acknowledged. The plan was worked out from the
library as it was at `planned_at`. If a title in it changed since, nothing is
applied (409 `import-plan-outdated`), those rows are planned again, and
adopting has to be asked for again. Otherwise the library ends up exactly as
the plan's `result`. Adopting twice changes nothing the second time.

### What a row becomes

A matched row becomes the entry's status, score, notes and favourite flag.
Its tags are added to the entry, each as the user's tag of that name, made if
there is none; an import takes no tag away.
Run 1 carries the row's dates, and each rewatch adds a run. The current
run gets a play for each watched episode, or for a watched movie. These
plays have `source = import` and point at the import. Importing the same
file again logs nothing twice.

No row is ever dropped. `total` always equals matched + applied + set_aside +
unmatched + failed + pending_retry, and a failed row records its reason. When
the import cannot go on, the rows it has not settled count as `pending_retry`,
and it goes back to `pending`, its `error` saying why:

- **A provider's rate limit.** Each request waits up to five minutes for it.
  Past that, the import stops asking, comes back when the provider allows
  (at most a day later), and spends none of the job's 30 attempts.
- **Its turn is over.** After five minutes the import lets the other queued
  jobs run, then goes on. That spends no attempt either.
- **The provider is down.** A run that settled rows first comes back after
  30 s and spends no attempt. One that settled none spends one and backs off
  (30 s, doubling, capped at an hour): about a day of an outage.

A run that settled rows also gives the job all its attempts back, whatever
stopped it, so a long list that keeps advancing is never given up on. When
the attempts run out the import is `failed`, its waiting rows are kept, and
an administrator retrying the job resumes it. A stored file that no longer
parses fails the import at once, with no completion notification.

Importing from Trakt, Letterboxd, AniList or Simkl is future work.

## Whole-server backups

A backup covers one account. To back up a whole server, dump the database
with `pg_dump`; see [DEPLOY.md, "Backups"](DEPLOY.md#5-backups-and-restore).
