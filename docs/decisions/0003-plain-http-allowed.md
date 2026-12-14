# 0003: Cloud server allows plain HTTP, with warnings

**Status:** Accepted (2026-12-14)

## Context

The cloud server is self-hosted, often on a LAN or homelab with no TLS. The plan says it must "work reliably over
http".

## Decision

- The server accepts plain HTTP.
- When a request does not come over TLS (as seen through the trusted proxies), the web UI shows a persistent warning.
  The desktop asks for a one-time confirmation per server before it pairs.
- Cookies carry `Secure` only when TLS is in use.
- The documentation recommends a reverse proxy that terminates TLS.
- "Reliably" also covers flaky links: every sync call is idempotent, uploads can resume, and clients retry with
  backoff.

## Consequences

- On plain HTTP, anyone on the network path can read passwords and tokens. The warnings say this, and the user
  accepts the risk.
- PKCE still stops an authorization code that leaks from being exchanged. It does not protect bearer tokens in
  transit.
- Built-in TLS or ACME support is out of scope. If it is added later, it is another option, not a requirement.
