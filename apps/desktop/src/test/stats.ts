// Fixtures and a scripted `stats_daily` for the tests of the stats page.
import type { DailyStats, StatsTotals } from '../models'
import { eachDay } from '../stats/dates'
import { commands, ok } from './core'

export const HOUR = 3_600_000

/** What `stats_daily` returns: one entry for each date from `from` to `to`, with `played` ms on the dates it names. */
export function dailyStats(
  from: string,
  to: string,
  played: Record<string, number> = {},
  asOf = Date.now(),
): DailyStats {
  return {
    as_of: asOf,
    days: eachDay({ from, to }).map((date) => ({ date, ms: played[date] ?? 0 })),
  }
}

/** What `stats_totals` returns, summed from the games the test names. */
export function totals(
  games: { game_id: string; session_seconds?: number; imported_seconds?: number }[] = [],
): StatsTotals {
  const rows = games.map((g) => {
    const session_seconds = g.session_seconds ?? 0
    const imported_seconds = g.imported_seconds ?? 0
    return {
      game_id: g.game_id,
      session_seconds,
      imported_seconds,
      total_seconds: session_seconds + imported_seconds,
    }
  })
  const sum = (key: 'session_seconds' | 'imported_seconds' | 'total_seconds') =>
    rows.reduce((total, row) => total + row[key], 0)
  return {
    total_seconds: sum('total_seconds'),
    session_seconds: sum('session_seconds'),
    imported_seconds: sum('imported_seconds'),
    games: rows,
  }
}

/**
 * The quiet defaults of the stats commands: `stats_daily` answers with zero play on every day of the range it is
 * asked for, and `stats_totals` with no games. `resetCore` resets the commands to nothing, so call this after it.
 */
export function quietStats(): void {
  commands.statsDaily.mockImplementation(async (...args: unknown[]) => {
    const [from, to] = args as [string, string]
    return ok(dailyStats(from, to))
  })
  commands.statsTotals.mockResolvedValue(ok(totals()))
}
