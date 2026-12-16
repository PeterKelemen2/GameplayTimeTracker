// The sessions of one game for the game page: newest first, with the running one on top, in pages. It loads
// through `sessions_list` and loads again on the events that change the list (ADR 0025).
import { onScopeDispose, reactive, watch } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { Session } from '../models'
import { listenAll } from '../stores/events'

/**
 * How many sessions `sessions_list` returns at most (`LIST_PAGE_SIZE` in the core). A page of this size may have
 * an older page behind it. A shorter page is the last one.
 */
export const SESSIONS_PAGE_SIZE = 200

export type SessionsStatus = 'loading' | 'ready' | 'error'

/** The sessions of `rows` that `known` does not hold yet, so a session that moved between pages shows once. */
function merge(known: Session[], rows: Session[]): Session[] {
  const ids = new Set(known.map((session) => session.id))
  return [...known, ...rows.filter((session) => !ids.has(session.id))]
}

/** Call it from a component's `setup`: it stops listening when the component goes away. */
export function useSessions(gameId: () => string) {
  const state = reactive({
    sessions: [] as Session[],
    status: 'loading' as SessionsStatus,
    error: null as IpcError | null,
    /** The last page that was loaded was full, so there may be older sessions. */
    hasMore: false,
    loadingMore: false,
    /** Why "Show older" failed. The list that is shown stays as it was. */
    moreError: null as IpcError | null,
  })
  /** How many pages are loaded. A reload fetches this many again, so older pages do not vanish. */
  let pages = 1
  let version = 0
  let disposed = false
  let stopListening: (() => void) | undefined

  async function reload(): Promise<void> {
    const mine = ++version
    const id = gameId()
    try {
      let sessions: Session[] = []
      let more = false
      let before: number | null = null
      for (let page = 0; page < pages; page++) {
        const rows: Session[] = await unwrap(commands.sessionsList(id, before))
        if (mine !== version || disposed) return
        sessions = merge(sessions, rows)
        more = rows.length >= SESSIONS_PAGE_SIZE
        const last = rows[rows.length - 1]
        if (!more || last === undefined) break
        before = last.started_at
      }
      state.sessions = sessions
      state.hasMore = more
      state.status = 'ready'
      state.error = null
      state.moreError = null
    } catch (thrown) {
      if (mine !== version || disposed) return
      state.error = toIpcError(thrown)
      // A failed refresh keeps showing the list that is already there.
      if (state.status === 'loading') state.status = 'error'
    }
  }

  /** Loads the page behind the last session that is shown. */
  async function loadMore(): Promise<void> {
    const last = state.sessions[state.sessions.length - 1]
    if (state.loadingMore || !state.hasMore || last === undefined) return
    const mine = version
    state.loadingMore = true
    state.moreError = null
    try {
      const rows = await unwrap(commands.sessionsList(gameId(), last.started_at))
      // A reload that ran meanwhile has the newer list. The user can press the button again.
      if (mine !== version || disposed) return
      state.sessions = merge(state.sessions, rows)
      state.hasMore = rows.length >= SESSIONS_PAGE_SIZE
      pages += 1
    } catch (thrown) {
      if (mine === version && !disposed) state.moreError = toIpcError(thrown)
    } finally {
      state.loadingMore = false
    }
  }

  async function start(): Promise<void> {
    const unlisten = await listenAll([
      events.gamesChanged.listen(({ payload }) => {
        if (payload.game_ids.length === 0 || payload.game_ids.includes(gameId())) void reload()
      }),
      // A session that reached its minimum length is written and shows. An ended one gets its end.
      events.sessionStarted.listen(({ payload }) => {
        if (payload.game_id === gameId()) void reload()
      }),
      events.sessionEnded.listen(({ payload }) => {
        if (payload.game_id === gameId()) void reload()
      }),
      events.coreResync.listen(() => void reload()),
    ])
    if (disposed) unlisten()
    else stopListening = unlisten
    await reload()
  }

  // The page is reused when the route changes from one game to another.
  watch(gameId, () => {
    pages = 1
    state.sessions = []
    state.hasMore = false
    state.moreError = null
    state.status = 'loading'
    void reload()
  })
  onScopeDispose(() => {
    disposed = true
    stopListening?.()
  })
  void start()

  return { state, reload, loadMore }
}
