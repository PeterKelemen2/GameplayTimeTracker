// The data of the stats page: the daily playtime of one range (`stats_daily`) and the all-time totals
// (`stats_totals`). Both load when the page opens, and load again on the events that change them. While a session
// runs, the daily data also loads once a minute, because the core counts the running session up to the time of
// the query (ADR 0022). The totals do not need that: they count ended sessions, and the page adds the running time
// from its clock, as the library cards do.
import { onScopeDispose, reactive, watch } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { DayPlaytime, StatsTotals } from '../models'
import { useActiveSessions } from '../stores'
import { listenAll } from '../stores/events'
import type { CivilDate } from './dates'
import { localTimeZone } from './timeZone'

/** What the page asks `stats_daily` for. */
export interface DailyQuery {
  from: CivilDate
  to: CivilDate
  /** One game, or every game with `null`. */
  gameId: string | null
}

/** An answer, with the question it answers: the chart and the table always show the range they were asked for. */
export interface DailyData extends DailyQuery {
  /** The time a running session counted up to, in epoch milliseconds. */
  asOf: number
  days: DayPlaytime[]
}

/** How often the daily data loads again while a session runs. */
export const REFRESH_MS = 60_000

const sameQuery = (a: DailyQuery | null, b: DailyQuery): boolean =>
  a !== null && a.from === b.from && a.to === b.to && a.gameId === b.gameId

/** Call it from a component's `setup`: it stops listening and stops its timer when the component goes away. */
export function useStats(query: () => DailyQuery) {
  const sessions = useActiveSessions()
  const state = reactive({
    daily: null as DailyData | null,
    dailyError: null as IpcError | null,
    totals: null as StatsTotals | null,
    totalsError: null as IpcError | null,
  })
  let dailyRuns = 0
  let totalsRuns = 0
  let disposed = false
  let stopListening: (() => void) | undefined
  let timer: ReturnType<typeof setInterval> | undefined

  /** Asks again. Only the newest answer counts, so a slow old one cannot replace a fresh one. */
  async function reloadDaily(): Promise<void> {
    const mine = ++dailyRuns
    const asked = { ...query() }
    try {
      const result = await unwrap(
        commands.statsDaily(asked.from, asked.to, localTimeZone(), asked.gameId),
      )
      if (mine !== dailyRuns || disposed) return
      state.daily = { ...asked, asOf: result.as_of, days: result.days }
      state.dailyError = null
    } catch (thrown) {
      if (mine !== dailyRuns || disposed) return
      state.dailyError = toIpcError(thrown)
      // A failed refresh of the same range keeps what is on the screen. Another range has nothing to show.
      if (!sameQuery(state.daily, asked)) state.daily = null
    }
  }

  async function reloadTotals(): Promise<void> {
    const mine = ++totalsRuns
    try {
      const totals = await unwrap(commands.statsTotals())
      if (mine !== totalsRuns || disposed) return
      state.totals = totals
      state.totalsError = null
    } catch (thrown) {
      if (mine === totalsRuns && !disposed) state.totalsError = toIpcError(thrown)
    }
  }

  function reloadAll(): void {
    void reloadDaily()
    void reloadTotals()
  }

  /**
   * A session ended: its time now belongs to the totals. The core has the true numbers after the reload, but the
   * running clock stops at once, so without this the totals would drop for a moment.
   */
  function addEndedSession(gameId: string, startedAt: number, endedAt: number): void {
    const totals = state.totals
    const entry = totals?.games.find((g) => g.game_id === gameId)
    if (totals === null || entry === undefined) return
    const seconds = Math.max(0, Math.round((endedAt - startedAt) / 1000))
    entry.session_seconds += seconds
    entry.total_seconds += seconds
    totals.session_seconds += seconds
    totals.total_seconds += seconds
  }

  async function start(): Promise<void> {
    const unlisten = await listenAll([
      events.sessionStarted.listen(reloadAll),
      events.sessionEnded.listen(({ payload }) => {
        addEndedSession(payload.game_id, payload.started_at, payload.ended_at)
        reloadAll()
      }),
      events.gamesChanged.listen(reloadAll),
      events.coreResync.listen(reloadAll),
    ])
    if (disposed) unlisten()
    else stopListening = unlisten
    reloadAll()
  }

  // Another range or another game.
  watch(
    () => {
      const { from, to, gameId } = query()
      return `${from} ${to} ${gameId ?? ''}`
    },
    () => void reloadDaily(),
  )

  // The timer runs only while a session runs, so an idle page wakes nothing up.
  watch(
    () => sessions.anyRunning.value,
    (running) => {
      clearInterval(timer)
      timer = running ? setInterval(() => void reloadDaily(), REFRESH_MS) : undefined
    },
    { immediate: true },
  )

  onScopeDispose(() => {
    disposed = true
    clearInterval(timer)
    stopListening?.()
  })
  void start()

  return { state, reloadDaily, reloadTotals, reloadAll }
}
