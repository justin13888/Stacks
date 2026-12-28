# ADR 0004: Sign-in, sessions and peer signatures

- Status: accepted
- Date: 2026-10-23, revised 2026-12-27 (API tokens removed, #184) and
  2026-12-28 (peer signatures, #220)
- Issue: #6

## Context

Stacks authenticated with a hand-rolled OpenID Connect flow that decoded the
id_token without checking its signature, then issued HS-signed JWT access
tokens and rotating refresh tokens. The web app kept the refresh token in
`localStorage`, where any script on the page can read it. API tokens carried
scopes that nothing enforced. `jsonwebtoken` and `WW_SECRET_KEY` existed only
for this.

Stacks is a self-hosted app with one web client served from its own origin.

## Decision

### Sign-in: OpenID Connect through `openidconnect`

The authorization code flow with PKCE (S256), through the `openidconnect`
crate:

1. `POST /api/v1/auth/oidc/authorizations` records a pending request
   (`oidc_login_states`: state, nonce, PKCE verifier, ten-minute expiry) and
   returns the provider's authorization URL. The verifier never leaves the
   server before the code is exchanged. The response also sets the `state` as the `stacks_login`
   cookie (`HttpOnly; SameSite=Lax; Path=/api/v1/sessions`, ten minutes),
   which binds the sign-in to the browser that began it.
2. The provider redirects the browser back to the web app with `code` and
   `state`, which it posts to `POST /api/v1/sessions`.
3. The API refuses a `state` the browser's `stacks_login` cookie does not
   carry (the login-CSRF check: an attacker's own `code` and `state`, sent to
   a victim in a callback link, would otherwise sign the victim into the
   attacker's account). It then consumes the pending request (single use:
   the replay check), exchanges the code with the verifier, and has
   `openidconnect` verify the id_token: signature against the provider's
   JWKS, issuer, audience, expiry and nonce. Only then is the account found
   or created by `(issuer, subject)`, and the sign-in cookie is cleared.

An address in `WW_ADMIN_EMAILS` makes the account an administrator only when
the id_token says `email_verified: true`. A provider that lets users set an
unverified address would otherwise let anyone claim an allowlisted one.

Discovery is cached for five minutes. When `WW_OIDC_INTERNAL_ISSUER` is set,
discovery and the token and JWKS endpoints use that address while the
browser keeps the public one and id_tokens must still name the public issuer
(the containerised "split horizon"). `openidconnect` runs on the workspace
reqwest through oauth2's `AsyncHttpClient`, with redirects disabled and a
1 MiB response cap.

#### With a client key: FAPI 2.0

`WW_OIDC_CLIENT_SECRET` and `WW_OIDC_CLIENT_KEY` are alternatives, and exactly
one is set (#176). The key, an Ed25519 private key, makes every sign-in follow
the FAPI 2.0 Security Profile; there is no switch per feature, so a deployment
cannot end up with half of it. The steps above change as follows:

- **Client authentication** is `private_key_jwt`: an assertion signed for each
  request, with the issuer as its only `aud` (a string), a fresh `jti` and a
  lifetime of 60 seconds.
- **The authorization request is pushed** (RFC 9126). The browser gets only
  `client_id` and `request_uri`.
- **The code is exchanged with a DPoP proof** (RFC 9449), signed with a key
  made for that exchange, and repeated once when the provider answers
  `use_dpop_nonce`. A token that is not of type `DPoP` is refused. Stacks
  reads the id_token and calls nothing with the access token, so nothing
  after the exchange needs a proof and the key is never stored.
- **The callback's `iss` is required** (RFC 9207) and must be the issuer. With
  a secret it is optional, and still checked when it is there.
- **The id_token's signature** must be PS256, ES256 or EdDSA, the algorithms
  the profile allows, and one the provider lists. RS256 is refused even when
  the provider lists it.

Assertions and proofs are signed with `EdDSA` only. Discovery refuses a
provider whose metadata leaves any of this out. At startup that refusal stops
the process; a provider that does not answer does not, because an outage of
the provider should not keep Stacks from restarting for those signed in.

`openidconnect` builds the requests and still verifies the id_token; it has no
support for assertions, pushed requests or DPoP, so `core/src/auth/oidc/` adds
those three. `core` signs with `ed25519-dalek`, which `openidconnect` already
brings in.

Failures are classified: a refused or forged sign-in is a 400
`sign-in-failed` (start again), an unreachable or misbehaving provider a 502
`identity-provider-unavailable`, a deactivated account a 403
`account-deactivated`.

### Sessions: opaque, server-side, in an httpOnly cookie

A sign-in creates a `sessions` row holding the SHA-256 of a 256-bit random
token, and sets the token as the `stacks_session` cookie:

- `HttpOnly` (no script can read it), `SameSite=Lax`, `Path=/api`,
  `Max-Age` of the session's lifetime (`WW_SESSION_TTL_SECS`, 30 days);
- `Secure` whenever the web app is served over HTTPS (read from the OIDC
  redirect URI's scheme).

There are no JWTs and nothing to refresh: a request with the cookie is
looked up by hash, signing out (`DELETE /sessions/current`) deletes the row
and clears the cookie, and `DELETE /sessions/{id}` ends another device's
session. Revocation takes effect on the next request. `last_seen_at` is
refreshed at most every five minutes, so reads do not become writes.

Cross-site request forgery is refused twice: by the cookie's `SameSite=Lax`
in the browser, and by the API's Fetch Metadata check (`Csrf`), which refuses
an unsafe request whose `Sec-Fetch-Site` says it came from another site.

### Guards

The session is the only credential a user has. A peer signature, below, is a
server's. Each has its own scheme in the OpenAPI document and its own guards:

| Guard | Accepts | Used by |
| --- | --- | --- |
| `SignedIn` | a session | everything of the caller's own |
| `Administrator` | an administrator's session | `/admin/*` |
| `SignedPeer` | a configured Beam server's signature | `/peer/*`, except `/peer/key`, which anyone may read |

Neither credential is read where the other is expected: a session cookie at a
peer operation is an unsigned request, and a signed request at any other
operation is signed out.

Anyone else's session at an administrative operation gets 403
`administrator-required`. A request without the cookie is signed out (401),
whatever `Authorization` header it carries. A valid session of a deactivated
account gets 403 `account-deactivated`. `api/tests/guards.rs` checks every
operation in the document.

### Peer signatures

A Beam server the administrator configured calls Stacks with an HTTP Message
Signature over each request, made with Ed25519 and ML-DSA-65 together
([the protocol](../peer-protocol.md); #220). It holds nothing Stacks issued, so
there is no secret to store or leak on this side.

- **Who is a peer is configuration**, never something a request or a user can
  add: a name, an address and the fingerprint of the peer's key. Stacks fetches
  the key itself from the configured address and holds it to the fingerprint,
  and never replaces one that matched. A peer without a known key gets a 503,
  not a 401, because its request may be fine.
- **A signature covers the body, and a guard does not see one.** `SignedPeer`
  verifies the head, so a stranger is refused before its body is read. The
  extractor every peer operation takes its body in, `Signed<_>`, then reads at
  most 256 KiB, checks the digest, and spends the nonce. Only it names the
  peer, so an operation cannot act for a peer whose body was not checked.
- **Nonces are rows** in `peer_nonces` until the request could no longer be
  accepted, so a request cannot be replayed across a restart. When one cannot
  be written, the request is refused with a 503.
- **The 401 has the protocol's type**, `signature-refused`, and says what was
  wrong. A guard can only answer `about:blank`, so the interceptor on the peer
  operations, `Signatures`, writes it.
- These operations are mounted beside the ones browsers call, with a rate limit
  of their own and without the Fetch Metadata check, which protects a cookie
  they do not read.
- A refused request is logged and counted, and is not shown against a peer: the
  key it names is a claim until the signatures verify.

The operator's `/metrics` listener is not part of this API: a scraper sends
`WW_METRICS_TOKEN` there (ADR 0005).

When PostgreSQL cannot be reached to check a credential, kynos 0.4 let an
authenticator answer only 401 or 403
([getkono/kynos#993](https://github.com/getkono/kynos/issues/993)). A 401
would make the web app treat the session as gone and sign the user out during
an outage, so Stacks answers 403 `credential-store-unavailable`, which a
client can tell apart and retry. kynos 0.5 added the 503
(`AuthRejection::unavailable`); moving to it changes a status clients see, so
it is a change of its own, not yet made.

## Alternatives rejected

- **Keep JWT access and refresh tokens.** Revocation is either impossible
  (until expiry) or a server-side lookup anyway; a refresh token still has to
  live somewhere the browser can send it, and `localStorage` is readable by
  any injected script. An opaque session is one lookup and is revoked by
  deleting a row.
- **A token-mediating backend in the web container.** Stacks' web container
  is static files behind nginx; the API is already same-origin through it, so
  the API can set the cookie itself.
- **Sessions in Redis.** One more service to run for a single-process app
  whose database is already PostgreSQL.
- **API tokens for scripts.** Stacks had them until #184: personal `stk_`
  bearer tokens with `read`, `write` and `admin` scopes. Nothing in Stacks
  used them, and they were a second kind of credential to secure, document
  and maintain. The upgrade deletes every token.
- **A hand-rolled OIDC client.** It has to implement signature, issuer,
  audience, expiry and nonce checks itself, and omitting any one of them
  still lets sign-in appear to work. `openidconnect` verifies everything the
  specification requires and is maintained.

## Consequences

- `WW_SESSION_TTL_SECS` is the only authentication lifetime setting, and
  there is no token-signing secret: `WW_SECRET_KEY`,
  `WW_ACCESS_TOKEN_TTL_SECS` and `WW_REFRESH_TOKEN_TTL_SECS` are not read.
- The web app holds no credential: it calls the API with
  `credentials: "include"` and learns who is signed in from
  `GET /api/v1/sessions/current`.
- `rsa` reaches the tree through `openidconnect`, for verifying RS256
  id_tokens; its RUSTSEC-2023-0071 advisory (private-key timing) is ignored in
  `deny.toml` with that reason, since Stacks performs no RSA private-key
  operation.
