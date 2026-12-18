# 0039: HTTP hardening: headers, a 64 KiB body limit, trusted proxies, per-replica rate limits and the server-info endpoint

**Status:** Accepted (2026-12-17), amended by [ADR 0042](0042-m5-security-review-decisions.md) and [ADR 0043](0043-desktop-pairing-oauth-devices-token-rotation-revocation.md)

## Context

[cloud.md § Security headers and request limits] and [cloud.md § Transport security] list the headers, the body
limits, the trusted proxy rule and the rate limiters. M5 builds them for every route it has. Open points: how the body
limit is applied, how the client IP and the TLS status are read from proxy headers, the numbers of each rate limit,
where the limiter keeps its state with several replicas, and what `GET /api/v1/server-info` returns.

Items marked (lead) were decided by the lead engineer during the M5 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Headers

- Every response carries the CSP of [cloud.md § Security headers and request limits],
  `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`. `Strict-Transport-Security: max-age=31536000`
  is sent only when the request came over TLS.
- (lead) Every `/api/` response also carries `Cache-Control: no-store`. No route sends CORS headers. Reason: API
  answers hold personal data and must not stay in a shared or browser cache.

### Body limit

- (lead) In M5 every route has a 64 KiB limit: `tower_http`'s `RequestBodyLimitLayer` on the router (it checks
  `Content-Length` early and caps a streamed body) and axum's `DefaultBodyLimit` for the extractors. A body over the
  limit gets `413` with the JSON error shape, code `request.too_large`. Reason: two layers, so neither a declared nor
  an undeclared length gets past. M7 routes with bigger limits must be layered per route.

### Trusted proxies

- `GTT_TRUSTED_PROXIES` is a comma-separated list of IPs or CIDRs; the default is empty. Only when the TCP peer is in
  the list does the server read `X-Forwarded-For` and `X-Forwarded-Proto`. IPv4-mapped IPv6 peers are normalised to
  IPv4 first.
- **Client IP.** All `X-Forwarded-For` headers are joined in order. The client IP is the rightmost entry that is not
  a trusted proxy. If every entry is trusted, it is the leftmost. An entry that does not parse stops the walk, and the
  last trusted hop (the address that appended it) is used.
- **TLS.** The request came over TLS when the rightmost `X-Forwarded-Proto` value is `https`. (lead) Reason: the
  rightmost value was set by the trusted peer; values to its left may come from the client.
- An untrusted peer that sends any `X-Forwarded-*` header is ignored, and the server logs one warning per process,
  not one per request.

### Rate limits

- The limiter is in process, one per replica, with the keyed limiters of the `governor` crate. The docs say that the
  limits apply per replica.
- (lead) The numbers. Reason: generous for a person in a browser, tight where a password is guessed or a token is
  redeemed.

  | Limit                          | Key                          | Rate                                     |
  |--------------------------------|------------------------------|------------------------------------------|
  | General, every route           | client IP                    | 600 a minute, burst 300                  |
  | General, with a session cookie | `sha256` of the cookie value | 300 a minute, burst 120                  |
  | Login                          | client IP                    | 20 in 5 minutes                          |
  | Login failures                 | (email, client IP)           | n ≥ 5 failures: `429` for 2^(n−5) s, at most 15 minutes |
  | Login failures                 | email, across IPs            | n ≥ 10 failures in 15 minutes: each attempt waits `min(n−9, 5)` s |
  | Setup, register (invites)      | client IP                    | 10 in 15 minutes                         |

- A refused request gets `429 rate_limited` with `Retry-After`.
- The per-email delay slows an attempt, and never refuses it: no one can lock an account out. The counters use the
  lower-cased email string, so an unknown email behaves like a known one. A successful login clears the (email, IP)
  counter.
- Every limit is checked before any password hashing.
- The keyed state is pruned every minute (`retain_recent`, and the failure maps).

### Logs

The server never logs query strings: the request span has the method and the path only. A test checks this for
`/setup` and `/invite`.

### Server info

`GET /api/v1/server-info` exists now, because M6 needs it. It is public and returns:

```json
{ "version": "…", "min_desktop_version": "3.0.0", "registration_mode": "closed",
  "tls": false, "sgdb_proxy": false, "setup_required": false }
```

- `tls` is the TLS status of this request, as seen through the trusted proxies.
- (lead) `setup_required` is `true` while no user exists, so the web UI can send a visitor to the setup page. Reason:
  it reveals nothing that the setup token does not; without the token nobody can use the page.
- The type lives in the `protocol` crate, because the desktop reads it in M6.

## Consequences

- With N replicas, a client can make up to N times each limit. For home servers, which usually run one replica, this
  is acceptable, and the limiter needs no shared store.
- A missing `GTT_TRUSTED_PROXIES` behind a proxy makes every client share the proxy's IP and its per-IP limits. The
  warning says so.
- A route that needs a body over 64 KiB fails until it gets its own limit. That is the safe default.
- Anyone can see whether a server still needs its first admin.

[cloud.md § Security headers and request limits]: ../architecture/cloud.md#security-headers-and-request-limits
[cloud.md § Transport security]: ../architecture/cloud.md#transport-security
