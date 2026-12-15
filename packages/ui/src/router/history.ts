// History adapters. Paths here are router paths: encoded, starting with `/`, without the base.

export interface RouterHistory {
  /** The current path. */
  location(): string
  /** Index of the current entry. The router uses it to undo a cancelled back/forward step. */
  position(): number
  push(path: string): void
  replace(path: string): void
  /** Moves through the entries and then calls the listener (asynchronously for the browser). */
  go(delta: number): void
  /** Called after each back/forward step. */
  listen(onPop: () => void): void
  createHref(path: string): string
}

/** In-memory entries with back/forward, for the desktop webview, which has no visible URL. */
export function memoryHistory(initial = '/'): RouterHistory {
  const entries = [initial]
  const listeners: (() => void)[] = []
  let index = 0
  return {
    location: () => entries[index] as string,
    position: () => index,
    push: (path) => entries.splice(++index, Infinity, path),
    replace: (path) => entries.splice(index, 1, path),
    go(delta) {
      const next = Math.min(Math.max(index + delta, 0), entries.length - 1)
      if (next === index) return
      index = next
      for (const listener of listeners) listener()
    },
    listen: (listener) => listeners.push(listener),
    createHref: (path) => path,
  }
}

/** The History API, for the cloud web UI. `base` is the path the app is served under (default `/`). */
export function browserHistory({ base = '/' }: { base?: string } = {}): RouterHistory {
  const prefix = base.replace(/\/+$/, '')
  const history = window.history
  const position = (): number => (typeof history.state?.pos === 'number' ? history.state.pos : 0)
  if (typeof history.state?.pos !== 'number') history.replaceState({ pos: 0 }, '')
  return {
    location() {
      const path = window.location.pathname
      if (path !== prefix && !path.startsWith(`${prefix}/`)) return '' // Outside the base: no match.
      return path.slice(prefix.length) || '/'
    },
    position,
    push: (path) => history.pushState({ pos: position() + 1 }, '', prefix + path),
    replace: (path) => history.replaceState({ pos: position() }, '', prefix + path),
    go: (delta) => history.go(delta),
    listen: (listener) => window.addEventListener('popstate', () => listener()),
    createHref: (path) => prefix + path,
  }
}
