# 0046: A part of the SGDB proxy in M6: search and game lookup, with a Postgres cache, single-flight and an upstream limit

**Status:** Accepted (2026-12-18), amended by [ADR 0051](0051-m6-security-review-decisions.md)

## Context

[cloud.md § SteamGridDB proxy] plans the proxy for M8: search, game lookup, assets and images, with a cache, a per-user
rate limit and a global upstream limit. M6 needs part of it now. The Identify game dialog needs search results for
users without an SGDB key of their own, and the catalog needs a lookup to check an SGDB ID before it creates a row
([ADR 0045]).

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Scope

- M6 builds `GET /api/v1/sgdb/search?term=` and `GET /api/v1/sgdb/games/{sgdb_id}`. The asset and image routes stay in
  M8.
- `sgdb_cache` moves from the M8 migration to migration `0002`.

### Turning it on

- The proxy is on when `GTT_SGDB_API_KEY` is set. The key is checked as the desktop checks its key: 1 to 128 ASCII
  letters and digits; anything else stops the server at start. `server-info.sgdb_proxy` is then `true`.
- (lead) The key also has a `_FILE` form, `GTT_SGDB_API_KEY_FILE`, with the rules of the other `_FILE` settings.
  Reason: it is a secret, and [cloud.md § Deployment] already promised the `_FILE` form when the proxy arrives.
- Without a key, both routes answer `404 sgdb.disabled`.

### Auth and the client

- Cookie or bearer (`AuthAny` of [ADR 0043]). Never unauthenticated, so the server cannot become an open proxy for the
  admin's key.
- (lead) The proxy uses the `sgdb` crate's `SgdbClient`: HTTPS only, no redirects, a 10 s timeout and the size caps
  that the crate already has. Reason: the desktop uses the same client, and its limits are tested already.

### The cache

- `sgdb_cache(cache_key, response jsonb, fetched_at)`. The keys are `search:<term>` (trimmed, NFKC, lower-cased) and
  `game:<id>`.
- The TTL is 7 days.
- (lead) "SGDB does not know this ID" is cached too, as a not-found entry, for 1 day. Upstream errors are not cached.
  Reason: a client that sends the same made-up ID again costs no upstream request, and an error that passes does not
  stick for a week.
- A daily cleanup task deletes rows past their TTL.
- **Single-flight.** Concurrent misses for one key share one upstream request, through an in-process map of shared
  futures.

### Limits

- The term has 1 to 100 characters after trim.
- (lead) Per user: 30 requests a minute, burst 10 (`429 rate_limited`). Reason: a person who types into a search box
  sends a few requests a minute; the burst covers a dialog that opens with a search.
- (lead) The catalog's lookups of new SGDB IDs (`games:resolve`, `:map`, [ADR 0045]) count against the same per-user
  limit. When it is spent, the lookup is not made and the catalog row is made unverified; the call is never refused
  for it. Reason: without this, one user's desktop could send many new IDs and use the whole global upstream limit,
  and every other user's proxy requests would get `503 sgdb.busy`.
- A global upstream limit of 2 requests a second keeps the admin's key under SGDB's own limits. (lead) A request that
  would wait more than 5 s for its turn gets `503 sgdb.busy` with `Retry-After`. Reason: a request must not wait until
  the 30 s request timeout of [ADR 0042] cuts it off.
- An upstream failure is `502 sgdb.upstream_failed`.

### Types

`protocol` holds the answer type `SgdbGame { id, name, release_year?, verified }`. The search answers a list of them.

### The desktop

- A cloud implementation of `SgdbSource` serves search and game lookup. Assets still come from the user's own key;
  M8 adds images.
- The fallback order of [cloud.md § SteamGridDB proxy]: the connected cloud proxy, then the user's own key, then none.

## Consequences

- A user without an SGDB key can identify games on a server whose admin set a key.
- Without a server key, the Identify game dialog has no SGDB search unless the user has a key, and catalog rows stay
  unverified.
- One search or lookup serves every user for a week, so the admin's key sees few requests.
- M8 adds the asset and image routes, the image cache on disk and the admin's SGDB status page on top of this.

[ADR 0042]: 0042-m5-security-review-decisions.md
[ADR 0043]: 0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0045]: 0045-game-identity-and-mapping.md
[cloud.md § Deployment]: ../architecture/cloud.md#deployment
[cloud.md § SteamGridDB proxy]: ../architecture/cloud.md#steamgriddb-proxy
