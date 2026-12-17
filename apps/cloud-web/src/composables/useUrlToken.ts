// The setup and invite links carry a secret token in the address: `/setup?token=…`, `/invite?token=…`. The page
// reads it when it loads and removes it from the address at once with `history.replaceState`, so it stays out of the
// address bar, the history and any `Referer`. The token then lives in memory only, and goes to the server only in a
// POST body (ADR 0041).

/** Reads the `token` query value, takes it out of the address, and returns it (`''` when there is none). */
export function takeTokenFromUrl(): string {
  const url = new URL(window.location.href)
  const token = url.searchParams.get('token') ?? ''
  if (url.searchParams.has('token')) {
    url.searchParams.delete('token')
    // `history.state` stays as it is: the router keeps its position there.
    window.history.replaceState(window.history.state, '', url.pathname + url.search + url.hash)
  }
  return token
}
