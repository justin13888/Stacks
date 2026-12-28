# ADR 0015: The Stacks and Beam link protocol

- Status: accepted
- Date: 2026-12-28
- Issue: #219 (part of #13)
- Supersedes: [ADR 0013](0013-beam-integration-deferred.md)

## Context

ADR 0013 left Beam out of v0.1.0 and listed what Beam would have to provide: a
bearer service token, a library feed, a webhook, and user matching through a
shared identity provider. That design made Stacks the client of a server that
knew nothing about it.

Stacks and Beam are sister projects with one maintainer, so both sides can
change. They are to be linked: watch history and resume positions sync both
ways, Stacks shows what a user can play on Beam, and Beam shows the user's
Stacks lists. That is two servers holding users' data and acting for them,
often run by different people, and possibly across the internet.

## Decision

[`docs/peer-protocol.md`](../peer-protocol.md) specifies the protocol, and is
the reference for both repositories. This record says why it is what it is.

1. **Both servers call each other, and neither polls.** Each keeps its own copy
   of watch data and works alone while the other is down.
2. **An administrator names peers by address and key fingerprint.** There is no
   discovery and no trust on first use. The public key is fetched, and accepted
   only when it matches.
3. **A user links their own two accounts in the browser.** Nothing is matched
   by email or OIDC subject, so the servers need not share an identity
   provider. This replaces ADR 0013's fifth requirement.
4. **Requests are signed, not authorized by a bearer token.** HTTP Message
   Signatures (RFC 9421) with a `Content-Digest` (RFC 9530) bind a request to
   its sender, receiver, content and time. A peer that receives one can neither
   replay it nor use it on another server, and no secret is ever sent.
5. **Keys are hybrid: Ed25519 and ML-DSA-65, and both must verify.** A link is
   configured once and kept for years. The hybrid survives a break of either
   algorithm: Ed25519 by a quantum computer, or the much younger ML-DSA by a
   flaw. The cost is a 4.5 KB header. Both come from `aws-lc-rs`, which the
   binary already links for TLS.
6. **The receiver is named by fingerprint in a signed header**, not by
   `@authority`, because a server behind a tunnel or proxy does not know every
   name it is reached by.
7. **Answers rely on TLS.** Signing them too would protect only a deployment
   that turned TLS off, which already takes an explicit setting.
8. **Watch data syncs as events with unique ids**, delivered at least once and
   applied once. The most recent change wins, separately for watched state and
   resume position.
9. **The shared part is one crate, `stacks-link`**, in this repository. It
   depends on neither `core` nor `api`, so Beam can use it as a git dependency
   pinned by `rev`. Wire types derive kynos's `Schema` behind the `schema`
   feature, so each server describes its peer operations from the same types.

### Another streaming service

The sync, availability and matching logic in `core` talks to a trait, never to
`stacks-link`. Beam is its first implementation, and #222, which needs the
first operations, adds both. In outline:

```rust
/// A server that plays titles, seen from one user's link to it.
pub trait StreamingService: Send + Sync {
    /// Deliver the user's changes, oldest first. Success covers all of them.
    async fn deliver(&self, link: &ServiceLink, changes: &[WatchChange]) -> Result<(), ServiceError>;
    /// Which of these titles the user may play, with links.
    async fn availability(&self, link: &ServiceLink, titles: &[TitleIds]) -> Result<Vec<Availability>, ServiceError>;
    /// Tell the service that the link was ended.
    async fn end(&self, link: &ServiceLink) -> Result<(), ServiceError>;
}
```

- Its types are `core`'s own: titles by external id, plays, voids and
  positions. The Beam implementation converts them to `stacks-link`'s wire
  types, as `media/provider.rs` does for cameo (ADR 0010).
- `ServiceError` separates what the callers act on: the link has ended, it is
  suspended, try again later, or refused for good.
- What arrives takes one path whatever its source. Beam's peer operations turn
  events into the same `WatchChange`s and hand them to the sync service. A
  service that has to be polled, or that calls a webhook, would feed that
  service from a job or a route of its own.
- How a user links an account, and how the service is authenticated, belong to
  the implementation. They differ too much to share: Jellyfin and Plex have API
  tokens, and neither has a counterpart to pairing.

No second implementation is planned, and the trait grows only when one needs
it to.

## Alternatives rejected

- **Bearer tokens** (ADR 0013). A token sent to the wrong server is a stolen
  credential, it has to be stored readable on the calling side, and it says
  nothing about the content of the request.
- **Webhooks signed with a shared HMAC secret.** Both sides hold the secret, so
  either can forge the other's requests, and copying it between administrators
  is the weakest moment. A fingerprint can be read over the phone.
- **Mutual TLS.** It ends at the reverse proxy most deployments have, needs
  certificates issued and renewed, and leaves the application to trust a header
  from the proxy.
- **OAuth between the servers.** Each would become an authorization server, to
  issue bearer tokens that have the problems above.
- **Ed25519 alone, or ML-DSA alone.** Either is a single point of failure in a
  protocol meant to be left alone. Accepting either signature of the two would
  be as weak as the weaker one.
- **A private signature format.** RFC 9421 already answers how to canonicalize
  a request, and can be checked against other implementations.
- **Implementing the protocol in each repository.** Two implementations of the
  security-critical part would have to agree on every byte, and be reviewed
  twice.
- **Publishing `stacks-link` on crates.io.** It has two users, both in the
  maintainer's hands; a pinned `rev` is enough and promises nobody stability.

## Consequences

- #13's sub-issues build on this: peer configuration (#220), pairing (#221),
  history (#222), positions (#224), availability (#225) and lists (#226). Until
  then no server uses the crate, and nothing changes for users.
- Any server can speak the protocol by following the document. An
  implementation is checked against `link/vectors/v1.json`.
- `stacks-link-ml-dsa-65` is a private RFC 9421 algorithm name. If ML-DSA is
  registered, adopting that name is a new protocol version.
- The servers' clocks must agree to within 30 seconds. The administrator sees
  the difference (#220).
- A change to the wire format has to consider a peer that has not been upgraded
  yet; the versioning rule is in the document.
