// The geometry of the stacked daily chart (ADR 0023). Pure functions: days in, numbers out. The component copies them
// into SVG attributes, so nothing here reads the DOM or a theme.
import type { DailyStatsDay } from '../api/bindings'

/** How many games get a color of their own. The rest are summed into one "Other" series. */
export const SERIES_COLORS = 4
export const OTHER = 'other'

export const CHART_WIDTH = 720
export const CHART_HEIGHT = 280
const MARGIN = { top: 12, right: 16, bottom: 32, left: 56 }
const BAR_FILL = 0.75
const BAR_MAX_WIDTH = 48
const MAX_TICKS = 4
const STEPS_MIN = [1, 2, 5, 10, 15, 20, 30, 60, 120, 180, 240, 360, 480, 720, 1440]

/** The game IDs that get a color: the most played of the range first. */
export function topGames(days: readonly DailyStatsDay[]): string[] {
  const sums = new Map<string, number>()
  for (const day of days) {
    for (const g of day.games) sums.set(g.user_game_id, (sums.get(g.user_game_id) ?? 0) + g.seconds)
  }
  return [...sums.entries()]
    .toSorted((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .slice(0, SERIES_COLORS)
    .map(([id]) => id)
}

/** The y axis: whole minutes or whole hours, at most four steps above zero. `max` is in seconds. */
export function niceAxis(maxSeconds: number): {
  max: number
  ticks: { value: number; label: string }[]
} {
  const wanted = maxSeconds > 0 ? maxSeconds / 60 : 60
  const step =
    STEPS_MIN.find((s) => Math.ceil(wanted / s) <= MAX_TICKS) ??
    Math.ceil(wanted / MAX_TICKS / 60) * 60
  const count = Math.ceil(wanted / step)
  const ticks = Array.from({ length: count + 1 }, (_, i) => {
    const minutes = i * step
    const label = i === 0 ? '0' : step >= 60 ? `${minutes / 60} h` : `${minutes} m`
    return { value: minutes * 60, label }
  })
  return { max: count * step * 60, ticks }
}

export interface Segment {
  /** The index of the series: a color slot, or `SERIES_COLORS` for "Other". */
  series: number
  seconds: number
  y: number
  height: number
}

export interface DayBar {
  date: string
  total: number
  x: number
  width: number
  slotX: number
  slotWidth: number
  segments: Segment[]
}

const round = (v: number): number => Math.round(v * 100) / 100

export function layoutStack(days: readonly DailyStatsDay[], top: readonly string[]) {
  const plot = {
    left: MARGIN.left,
    top: MARGIN.top,
    right: CHART_WIDTH - MARGIN.right,
    bottom: CHART_HEIGHT - MARGIN.bottom,
  }
  const plotHeight = plot.bottom - plot.top
  const slotWidth = days.length === 0 ? 0 : (plot.right - plot.left) / days.length
  const barWidth = Math.min(slotWidth * BAR_FILL, BAR_MAX_WIDTH)

  const perSeries = days.map((day) => {
    const seconds = Array.from({ length: SERIES_COLORS + 1 }, () => 0)
    for (const g of day.games) {
      const i = top.indexOf(g.user_game_id)
      seconds[i === -1 ? SERIES_COLORS : i]! += Math.max(0, g.seconds)
    }
    return seconds
  })
  const totals = perSeries.map((s) => s.reduce((a, b) => a + b, 0))
  const axis = niceAxis(Math.max(0, ...totals))

  const bars = days.map((day, i): DayBar => {
    const slotX = plot.left + i * slotWidth
    let y = plot.bottom
    const segments: Segment[] = []
    perSeries[i]!.forEach((seconds, series) => {
      if (seconds <= 0) return
      const height = (seconds / axis.max) * plotHeight
      y -= height
      segments.push({ series, seconds, y: round(y), height: round(height) })
    })
    return {
      date: day.date,
      total: totals[i]!,
      x: round(slotX + (slotWidth - barWidth) / 2),
      width: round(barWidth),
      slotX: round(slotX),
      slotWidth: round(slotWidth),
      segments,
    }
  })

  const yLabels = axis.ticks.map((t) => ({
    ...t,
    y: round(plot.bottom - (t.value / axis.max) * plotHeight),
  }))
  // Every day up to 14 days, then every 7th, then every 14th: the labels never touch.
  const every = days.length <= 14 ? 1 : days.length <= 31 ? 7 : 14
  const xLabels = bars
    .map((bar, i) => ({ date: bar.date, x: round(bar.slotX + slotWidth / 2), i }))
    .filter((l) => l.i % every === 0)

  return { plot, axis, bars, yLabels, xLabels, plotHeight, tick: 4 }
}
