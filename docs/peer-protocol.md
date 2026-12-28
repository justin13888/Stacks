# The Stacks and Beam peer protocol

How a Stacks server and a [Beam](https://github.com/justin13888/Beam) server
talk to each other. This is the reference for both repositories. The
[`stacks-link`](../link) crate implements the shared part of it (keys, signed
requests, wire types and the client), and both servers use that crate; the
decisions behind it are in [ADR 0015](adr/0015-stacks-beam-link-protocol.md).

- [Peers and links](#peers-and-links)
- [Keys](#keys)
- [Signed requests](#signed-requests)
- [Operations](#operations)
- [Pairing](#pairing)
- [Syncing watch data](#syncing-watch-data)
- [Problems](#problems)
- [Versioning](#versioning)
- [Threats considered](#threats-considered)

## Peers and links

A **peer** is a server the administrator of this one named, by address and key
fingerprint. Nobody else is trusted. A Stacks server may have several Beam
peers; a Beam server has one Stacks peer. Each calls the other, and neither
polls.

A **link** joins one Stacks account to one Beam account. The user makes it in
the browser ([Pairing](#pairing)); accounts are never matched by email or OIDC
subject, so the servers may use different identity providers. A link has a
random UUID, belongs to one peer, and is **active** until either side ends it.

Every operation on a link checks that the link belongs to the peer that signed
the request. A link of another peer is answered exactly like one that does not
exist ([`link-ended`](#link-ended)), so a peer reaches only the accounts linked
to it and learns nothing about any other.

A server ties a link to the peer's configuration, not to its fingerprint:
replacing a peer's key keeps its links, and removing the peer stops them.

Both servers keep their own copy of watch data, and work alone while the other
is down.

### Addresses

The administrator configures an **origin** (scheme, host and port, no path) at
which this server reaches the peer, and the origin the peer's users open,
where the two differ. The address must be `https://`. Plain `http://` needs an
explicit setting per peer, and is only for a network that encrypts by itself.

The recommended network between the servers is a private network or tunnel
(WireGuard, Tailscale or similar). The protocol does not rely on one.

A reverse proxy in front of a peer has to pass the path, the query, the body
and the signature headers on unchanged. The `Signature` header is about
4.5 KB, and must fit the proxy's limit for one header line (nginx's default of
8 KB is enough).

## Keys

Each server has one hybrid key: an **Ed25519** key and an **ML-DSA-65** key
(FIPS 204), always used together.

**Secret.** `stacks-link-sk1_` followed by base64url, without padding, of 68
bytes:

| Bytes | Content |
| --- | --- |
| 0–31 | Ed25519 seed (RFC 8032) |
| 32–63 | ML-DSA-65 seed (`ξ` in FIPS 204) |
| 64–67 | the first four bytes of SHA-256 over `stacks-link-sk1_` and bytes 0–63, to catch a mistyped secret |

**Public key encoding, version 1.** The 26 bytes `stacks-link public key v1`
and a zero byte, the 32-byte Ed25519 public key, then the 1952-byte ML-DSA-65
public key.

**Fingerprint.** `sha256:` and the SHA-256 of that encoding, in 64 lower-case
hex digits. It is not secret. Administrators exchange fingerprints over a
channel they trust.

**Public key document.** Served unsigned to anyone at `GET {prefix}/key`:

```json
{ "version": 1, "ed25519": "<base64url>", "ml_dsa_65": "<base64url>" }
```

A server fetches its peer's document and accepts it only when the key's
fingerprint is the configured one. It may keep the key until its configuration
changes. A document that does not match is refused and reported; it never
replaces a key.

**Rotation.** Generate a new key, give its fingerprint to the other
administrator, and change both configurations. There is no period in which
both keys work: requests in between are refused, and events wait in the
sender's outbox.

## Signed requests

Every operation but the public key document is signed with
[HTTP Message Signatures](https://www.rfc-editor.org/rfc/rfc9421) (RFC 9421).
A request carries four headers, each exactly once:

| Header | Value |
| --- | --- |
| `Content-Digest` | `sha-256=:…:`, the digest of the body ([RFC 9530](https://www.rfc-editor.org/rfc/rfc9530)). A request without a body carries the digest of zero bytes. |
| `Stacks-Link-Receiver` | the fingerprint of the server the request is for |
| `Signature-Input` | two members, `ed25519` and `ml-dsa-65` |
| `Signature` | two members with the same names |

Both members of `Signature-Input` cover the same components, in this order:

```
("@method" "@path" "@query" "content-digest" "stacks-link-receiver")
```

and have these parameters, in this order. They are the same in both members
except for `alg`.

| Parameter | Value |
| --- | --- |
| `created` | Unix time in seconds |
| `expires` | at most 60 seconds after `created`, and after it |
| `nonce` | 16 random bytes, base64url without padding |
| `alg` | `ed25519`, or `stacks-link-ml-dsa-65` |
| `keyid` | the fingerprint of the sender's key |
| `tag` | `stacks-link-v1` |

**`stacks-link-ml-dsa-65` is a private algorithm name.** RFC 9421's registry
has none for ML-DSA. It means the pure ML-DSA-65 signature of FIPS 204, with an
empty context string, over the signature base. Hedged and deterministic
signing are both valid.

`@authority` is left out on purpose. A peer is often reached at an address it
does not know itself (a tunnel, a proxy), so the receiver is named by its
fingerprint, which cannot be ambiguous.

### Verification

The receiver refuses a request, with [`signature-refused`](#signature-refused),
unless all of this holds:

1. Each of the four headers is present once and is well formed, and the
   components and parameters are exactly those above. Members with other names,
   which a proxy may have added, are ignored.
2. `Stacks-Link-Receiver` is this server's own fingerprint.
3. The lifetime is at most 60 seconds, `created` is at most 30 seconds in the
   future, and `expires` is at most 30 seconds in the past.
4. `keyid` is the fingerprint of a configured peer.
5. **Both** signatures verify. One that is missing is refused like one that is
   wrong, so nothing can downgrade a request to a single algorithm.
6. The body matches `Content-Digest`.
7. The nonce was not seen from this peer before.

Steps 1 to 5 need no body, so a server can refuse a stranger before reading
one. Nothing acts on a request before step 7. The nonce is recorded last, so
only a genuine request can fill the store, and it is kept in durable storage
until the request can no longer pass step 3: a restart does not forget it.

A sender signs every attempt anew, retries included.

`link/vectors/v1.json` in this repository pins a key, its encodings and
fingerprint, and the signature bases and signatures of two requests. The key in
it is public: never configure it.

### Answers

Answers are not signed. TLS authenticates them, which is why the address has to
be `https://` unless the network itself encrypts. The client:

- never follows a redirect;
- opens a connection within 5 seconds and finishes a call within 15;
- reads at most 4 MiB of an answer.

## Operations

`{prefix}` is `/api/v1/peer` on Stacks and `/v1/peer` on Beam. Bodies are JSON.
The types are in [`link/src/wire`](../link/src/wire), which documents every
field. An optional member without a value is left out; a receiver reads `null`
in its place the same way. A yes-or-no member that is left out means no.

| Receiver | Operation | Request | Success |
| --- | --- | --- | --- |
| both | `GET {prefix}/key` (unsigned) | | `200` `PublicKeyDocument` |
| Beam | `POST {prefix}/pairings/lookup` | `LookUpPairing` | `200` `PairingRequest` |
| Beam | `POST {prefix}/pairings/redeem` | `RedeemPairing` | `200` `RedeemedPairing` |
| Stacks | `POST {prefix}/pairings/confirm` | `ConfirmPairing` | `204` |
| both | `POST {prefix}/links/end` | `EndLink` | `204` |
| both | `POST {prefix}/events` | `LinkEventBatch` | `204` |
| Beam | `POST {prefix}/availability` | `AvailabilityQuery` | `200` `AvailableTitles` |
| Stacks | `POST {prefix}/watch-states` | `WatchStateQuery` | `200` `WatchStates` |
| Stacks | `GET {prefix}/list` | `LinkListQuery`, in the query | `200` `LinkListPage` |

Peer operations and browser sessions are separate: a session cookie opens no
peer operation, and a signature opens no other.

Servers limit the rate and body size of these operations. A `429` or `5xx` is
retried later, with backoff; `429` may carry `Retry-After`.

### Titles

A title is its kind and every external id the sender knows:

```json
{ "kind": "movie", "ids": { "tmdb": 550, "imdb": "tt0137523" } }
{ "kind": "show", "ids": { "tmdb": 1429, "tvdb": 267440, "anilist": 99147 } }
{ "kind": "episode", "show": { "tmdb": 1429 }, "season": 3, "number": 1, "air_date": "2018-07-23" }
```

An episode carries its show's ids, not its own. Season 0 holds the specials.
The receiver matches by exact id. It never guesses from a name, which is why a
title has none. Stacks tells the parts AniList splits a season into apart by the
`air_date`, and sends an episode of one under its show's TMDB id, season and
number when it knows them.

### Ending a link

Either side may end a link, for any reason. It stops both directions on its
own side at once, then calls `links/end`, and keeps trying while the peer
cannot be reached. The call succeeds for a link that was already ended or
never existed, and ends one that is still [pending](#a-lost-confirmation).

Until that call arrives the peer may still use the link. Every such request is
answered with [`link-ended`](#link-ended), and the caller then ends its own
side. History that was already synced stays on both.

### Availability

Beam answers which of up to 100 titles the linked user may play, under the
same access rules as its own library. A title it does not have, one the user
may not see and one whose files are missing are all absent from the answer, in
the same way. Each entry names its title by its index in the query, and carries
the title's address in the Beam web app; for a show, also that of each playable
episode when the query sets `episodes`.

Stacks uses a link only when it is under the address configured for that peer
(`PeerAddress::contains`), and never keeps an answer for another user.

### Watch states

When Beam adds a title, or a title gains an external id, it asks Stacks for the
linked user's state of up to 100 movies and episodes. Titles Stacks knows
nothing about are absent. `plays` is 0 for a title that was unwatched, and
`changed_at` says when.

### Lists

One page of the user's planned titles (`list=planned`) or favourites
(`list=favourites`), newest first. `limit` is at most 200, 50 by default;
`cursor` is the previous page's `next_cursor`. An item has the title, its name
and year, and the address of its Stacks page: nothing else about the user.

"Newest" is the title the user added to their library last. Titles they deleted
or blocked are on neither list. An entry AniList has for one season of a show
carries the show's TMDB id beside its own when Stacks knows it, so several
items may name the same show. A cursor belongs to the list it came from; with
any other, the answer is a `400`, and the caller starts from the first page.

## Pairing

The user links two accounts in one browser, with nothing to copy.

1. **Begin.** In Beam, the signed-in user chooses to connect Stacks. Beam
   creates a **code** of 256 random bits, valid once and for ten minutes. It
   stores only the code's SHA-256, tied to this browser session, and sends the
   browser to `{stacks}/connect/beam#peer={Beam's fingerprint}&code={code}`.
   The secret is in the fragment, which browsers send to no server.
2. **Approve.** The Stacks page removes the fragment from the address at once,
   and keeps it across a sign-in if one is needed. Stacks finds the peer among
   its configured ones by the fingerprint, and asks it whose code this is
   (`pairings/lookup`). It shows both account names and the name its own
   administrator gave that Beam server. The user approves or cancels.
3. **Redeem.** On approval Stacks chooses the link's id and spends the code
   (`pairings/redeem`), naming the Stacks account that approved. It creates a
   **confirmation**, of the same kind as the code, stores its SHA-256 with the
   pending link, and sends the browser to
   `{beam}/connect/stacks#confirmation={confirmation}`. The address is the one
   configured for the peer, never one from the request. Cancelling goes to
   `{beam}/connect/stacks#cancelled`.
4. **Confirm.** The Beam page removes the fragment and hands the confirmation
   to Beam. Beam accepts it **only from the browser session that began**, for
   the pairing that session began, and passes it to Stacks with the link's id
   (`pairings/confirm`). Stacks checks it against that link and that peer, and
   the link is active on Stacks. It is active on Beam once Beam has read the
   answer.

No link exists, and no watch data moves, before step 4.

- An unknown, expired or used code or confirmation is always
  [`pairing-refused`](#pairing-refused), without saying which.
- Redeeming is repeatable for the same code and the same link id, and
  confirming for the same link and confirmation, until they expire: a lost
  answer does not lose the pairing. Any other second use is refused.
- Beam refuses a link id it already has for another pairing.
- One link is active per Stacks account and Beam server, and per Beam account.

### A lost confirmation

Stacks has the link from the moment it accepts the confirmation, and Beam only
from the moment it reads the answer. Stacks may use the link in between, and
the answer may be lost.

From redemption until it reads that answer, Beam holds the link as **pending**.
It answers every operation on a pending link but `links/end` with
[`link-pending`](#link-pending), and acts on nothing in it. Stacks keeps its
events and tries again, as after a `5xx`. A request from Stacks never stands in
for the confirmation: only the browser session that began can complete the
pairing.

Beam repeats a `pairings/confirm` that got no answer, a `429` or a `5xx`,
keeping the confirmation in memory only, until it gets another answer or the
pending link expires. A refusal does not make the link active. A pending link
expires ten minutes after redemption, or when a confirm call under way at that
time has returned.

An expired link is one that does not exist. If Stacks did accept the
confirmation, its next request is answered with [`link-ended`](#link-ended), and
it ends its side. The user then pairs again.

## Syncing watch data

Either side sends what changed as a batch of 1 to 100 events, oldest first.
Every event has an `id`, unique within the link, the time `at` which the change
was made, and exactly one of:

| Member | Meaning |
| --- | --- |
| `play` | a movie or an episode was watched, or marked watched (`by_hand`) |
| `unwatched` | it is no longer watched |
| `progress` | its resume position changed, or was cleared (no `position`) |

```json
{
  "link": "018f3a52-7c1e-7d55-8a35-5a1f5e0c9b11",
  "events": [
    {
      "id": "0194214d-9b00-7c4e-9a6f-2f6b8d1c7e10",
      "at": "2027-01-01T20:00:00Z",
      "play": {
        "title": { "kind": "movie", "ids": { "tmdb": 550 } },
        "watched_at": "2027-01-01T20:00:00Z"
      }
    }
  ]
}
```

- **Delivery.** `204` means the receiver has dealt with every event, durably:
  applied it, held it, or dropped it. Anything else means it kept none, and the
  sender sends the batch again. The sender writes an event in the same
  transaction as the change, keeps it until it is delivered, and sends a link's
  events in order.
- **A batch the receiver refuses as invalid** (`400`, `413` or `422`) would be
  refused again. The sender sends its events one by one, and drops and reports
  the one that is refused.
- **Repeats.** An event whose `id` the link has already seen changes nothing.
- **Conflicts.** For watched or unwatched, and separately for the resume
  position, the change with the newest `at` wins. An `at` in the future counts
  as the time of arrival. An older `play` that arrives late is still added to
  the history. `unwatched` affects only plays older than it. Finishing or
  unwatching a title clears its position, unless the position is newer.
- **No echo.** An event is never sent back to the peer it came from. Stacks
  passes it on to the user's other Beam servers, with a new `id` and the same
  `at`.
- **Progress** is sent at most once every 30 seconds per title, and of the
  waiting ones only the latest per title.
- **Titles the receiver lacks.** Beam drops the event and asks for the title's
  [watch state](#watch-states) if it is added later. Stacks holds a play it
  cannot match exactly, and never guesses.
- **First link.** Each side sends one `play` per watched title, with the last
  time it was watched as both `at` and `watched_at`, and the number of plays as
  `count`. What one side has watched becomes watched on the other. A receiver
  that already has the title as watched adds nothing. Then it sends one
  `progress` per title that has a resume position, with the time it changed.

## Problems

Errors are RFC 9457 problem documents. The caller acts on these types, which
are this document's address followed by `#` and the name
(`stacks_link::wire::problems`). It treats any other type as a plain refusal
with that status.

### signature-refused

`401`. The request failed [verification](#verification). `detail` may give the
reason, which holds no secret. Usual causes are a clock that is wrong, or a
fingerprint that is not configured on the other side.

### link-ended

`410`. The link was ended, does not exist, or belongs to another peer. The
caller ends its own side.

### link-suspended

`403`. The link exists, but its account is disabled on the answering server.
The caller keeps its events and tries again later.

### link-pending

`409`. The link was redeemed, but the answering server has not yet learned that
its confirmation succeeded ([A lost confirmation](#a-lost-confirmation)). The
caller keeps its events and tries again soon, with backoff.

### pairing-refused

`404`. The code or confirmation is unknown, expired or used, or the link id is
taken.

## Versioning

The two servers are upgraded at different times, so version 1 stays compatible
with itself:

- **A receiver ignores what it does not know**: fields, and events with none of
  the members above. It acknowledges such an event and does not store it. An
  event with more than one of them is treated the same way.
- **A change within version 1 only adds**: an optional field, an event member,
  an operation or a problem type, each of which an older peer can miss without
  harm. A caller treats `404` with no known problem type as "the peer does not
  have this operation yet". A new title kind counts as breaking, because a
  title of an unknown kind makes its whole request invalid.
- **Anything else is a new version**, with a new `tag`, a new `version` of the
  key document where the key changes, and new test vectors. A server that moves
  to one accepts both for at least one minor release.
- **What is signed never changes within a version.** Verification compares the
  covered components and parameters exactly.

## Threats considered

**A stolen peer key.** Whoever has a server's secret can act as that server
towards its peers: read and change the watch data of accounts linked through
it, and read what availability and the lists reveal. It cannot reach other
accounts, sign in as a user, act as the other server, or link an account, since
that needs a code from a user's own session. Requests recorded earlier stay
unreadable under TLS. The remedy is a new key, and the new fingerprint in the
peer's configuration, which refuses the old one at once.

**One broken algorithm.** Forging a request takes both an Ed25519 and an
ML-DSA-65 signature. The fingerprint covers both keys, so neither can be
swapped.

**A replayed request.** The nonce is refused a second time while the request is
valid, across restarts, and the window refuses it afterwards.

**A redirected request.** The receiver's fingerprint is signed, so a request
for one server is refused by every other. A malicious Beam server cannot
forward what Stacks sent it to another Beam server. The client follows no
redirect, and the method, path, query and body are signed too.

**A malicious peer.** It can lie about accounts linked to it, and no others:
links are always looked up together with the peer that signed. What it sends is
treated as untrusted. Text is shown as text and links are used only under its
configured address, batches and answers are bounded, and a slow peer runs into
timeouts. It cannot make a server call any address but the configured one.

**A pairing link sent to a victim.** An attacker begins pairing in Beam and
sends the link to a victim, who approves it in Stacks. The confirmation returns
to the victim's browser, which is not the session that began, and Beam refuses
it. Beam does not complete a pairing because its code was redeemed, and never
shows the confirmation to the session that waits. The other way around, a
confirmation sent to a victim fails for the same reason.

**A stolen code or confirmation.** Either is useless alone. A code only leads
to an approval that has to return to the session that began, and a
confirmation is accepted only there. Both are single use, expire in ten
minutes, stay out of logs and `Referer` by travelling in the fragment, and are
stored hashed.

**A link used after it was ended.** The side that ended it refuses every
request on it at once, whether or not the other has heard. The refusal makes
the caller end its side.

**Someone on the network.** TLS hides the traffic and authenticates the
answers. If an administrator allowed plain `http` and the network does not
encrypt, requests still cannot be forged, altered or replayed, but both
servers' traffic can be read, and answers can be forged: a false `link-ended`
would end a link.

**Out of scope.** An administrator can read their own server's database, and so
the watch data synced to it.
