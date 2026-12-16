// The geometry of the daily chart (ADR 0023). Pure functions: days in, numbers and labels out. The chart component
// copies them into SVG attributes. Nothing here reads the DOM, the clock or a theme, so the tests need no DOM.
import {
  formatDayMonth,
  formatDayShort,
  formatMonthShort,
  isWeekStartDay,
  type CivilDate,
  type WeekStart,
} from './dates'

/** One day of the chart, as `stats_daily` returns it. */
export interface ChartDay {
  date: CivilDate
  /** Milliseconds played. */
  ms: number
}

/** The size of the SVG's `viewBox`. The SVG scales to the page; its aspect stays. */
export const CHART_WIDTH = 720
export const CHART_HEIGHT = 280

/** The space around the plot, for the axes and their labels. */
const MARGIN = { top: 12, right: 24, bottom: 32, left: 52 }
/** The part of a day's slot that its bar fills, and the widest a bar gets (so seven bars do not look like walls). */
const BAR_FILL = 0.75
const BAR_MAX_WIDTH = 48
/** A day with any playtime shows at least this tall, so one minute among eight hours is still visible. */
const MIN_BAR_HEIGHT = 1
/** The length of a tick mark. */
const TICK = 4
/** Up to this many days, every day has a label. Up to `WEEK_LABELS_UP_TO` days, every week does. Then every month. */
const DAY_LABELS_UP_TO = 14
const WEEK_LABELS_UP_TO = 92

const MINUTE_MS = 60_000
const HOUR_MIN = 60
/** The y axis has at most this many labels, the zero included (ADR 0023). */
const MAX_AXIS_LABELS = 5
/** The axis when there is nothing to draw: 0 to 4 hours, a usual evening of play. */
const EMPTY_AXIS_MIN = 4 * HOUR_MIN

/**
 * The steps that the y axis counts in, in minutes. Below an hour they divide the hour, from an hour up they are whole
 * hours, so the labels are never "90 m" next to "2 h".
 */
const STEPS_MIN = [1, 2, 5, 10, 15, 20, 30, 60, 120, 180, 240, 360, 480, 720, 1440]

export interface AxisTick {
  /** Milliseconds. */
  value: number
  label: string
}

export interface Axis {
  /** The top of the axis in milliseconds: the highest tick. */
  max: number
  /** From zero up, evenly spaced. At most five. */
  ticks: AxisTick[]
}

const finite = (ms: number): number => (Number.isFinite(ms) && ms > 0 ? ms : 0)

/**
 * The y axis for the highest value of the chart: a step of whole minutes or whole hours, and the fewest ticks
 * (five at most, zero included) that reach the value. No data gives an axis of four hours. A tick reads `30 m` or
 * `4 h`, and the zero reads `0`.
 */
export function niceAxis(maxMs: number): Axis {
  const value = finite(maxMs)
  const wanted = value === 0 ? EMPTY_AXIS_MIN : value / MINUTE_MS
  let step = STEPS_MIN.find((s) => Math.ceil(wanted / s) <= MAX_AXIS_LABELS - 1)
  // Beyond the table (a value of more than 4 days): whole hours again.
  step ??= Math.ceil(wanted / (MAX_AXIS_LABELS - 1) / HOUR_MIN) * HOUR_MIN
  const count = Math.ceil(wanted / step)
  const inHours = step >= HOUR_MIN
  const ticks = Array.from({ length: count + 1 }, (_, i) => {
    const minutes = i * step
    const label = i === 0 ? '0' : inHours ? `${minutes / HOUR_MIN} h` : `${minutes} m`
    return { value: minutes * MINUTE_MS, label }
  })
  return { max: count * step * MINUTE_MS, ticks }
}

/**
 * The indexes of the days that get an x label: every day up to 14 days, then the first day of each week (by
 * `weekStart`), then the first day of each month. The days are in order.
 */
export function labeledIndexes(days: readonly ChartDay[], weekStart: WeekStart): number[] {
  const all = days.map((_, i) => i)
  if (days.length <= DAY_LABELS_UP_TO) return all
  if (days.length <= WEEK_LABELS_UP_TO) {
    return all.filter((i) => isWeekStartDay(days[i]!.date, weekStart))
  }
  return all.filter((i) => days[i]!.date.endsWith('-01'))
}

export interface Bar {
  date: CivilDate
  ms: number
  /** The bar itself. `height` is 0 for a day with no playtime. */
  x: number
  y: number
  width: number
  height: number
  /** The whole slot of the day, from the top of the plot to its bottom: the area that has the day's tooltip. */
  slotX: number
  slotWidth: number
}

export interface XLabel {
  date: CivilDate
  /** The middle of the day's slot. */
  x: number
  text: string
  today: boolean
}

export interface YLabel extends AxisTick {
  y: number
}

export interface ChartLayout {
  width: number
  height: number
  /** The plot: the area inside the axes. */
  plot: { left: number; top: number; right: number; bottom: number }
  axis: Axis
  /** One per day, in the order of the days. */
  bars: Bar[]
  yLabels: YLabel[]
  xLabels: XLabel[]
  /** Where the tick marks start and end on the axes. */
  tick: number
}

export interface LayoutOptions {
  weekStart?: WeekStart
  /** Today's date in the user's zone. Its label is drawn in the text color. */
  today?: CivilDate | null
  /** For tests. */
  locale?: string
}

const round = (value: number): number => Math.round(value * 100) / 100

function labelText(
  days: readonly ChartDay[],
  index: number,
  indexes: readonly number[],
  locale?: string,
): string {
  const date = days[index]!.date
  if (days.length <= DAY_LABELS_UP_TO) return formatDayShort(date, locale)
  if (days.length <= WEEK_LABELS_UP_TO) return formatDayMonth(date, locale)
  // A month label has the year in January and on the first label, so a range of a year and a bit has no two "Dec".
  return formatMonthShort(date, date.slice(5, 7) === '01' || index === indexes[0], locale)
}

/**
 * Where everything of the chart goes, in `viewBox` units. The days are in order, one bar slot each. A bar's height
 * is the day's share of the y axis, which ends at a round number above the highest day. A value that is negative or
 * not a number counts as zero. Any number of days works; the cap of 366 comes from the core.
 */
export function layoutBars(
  days: readonly ChartDay[],
  width: number = CHART_WIDTH,
  height: number = CHART_HEIGHT,
  options: LayoutOptions = {},
): ChartLayout {
  const { weekStart = 'monday', today = null, locale } = options
  const plot = {
    left: MARGIN.left,
    top: MARGIN.top,
    right: Math.max(MARGIN.left, width - MARGIN.right),
    bottom: Math.max(MARGIN.top, height - MARGIN.bottom),
  }
  const plotWidth = plot.right - plot.left
  const plotHeight = plot.bottom - plot.top

  const values = days.map((day) => finite(day.ms))
  const axis = niceAxis(values.reduce((highest, v) => Math.max(highest, v), 0))
  const slotWidth = days.length === 0 ? 0 : plotWidth / days.length
  const barWidth = Math.min(slotWidth * BAR_FILL, BAR_MAX_WIDTH)

  const bars = days.map((day, i): Bar => {
    const ms = values[i]!
    const slotX = plot.left + i * slotWidth
    const barHeight =
      ms === 0 ? 0 : Math.min(plotHeight, Math.max(MIN_BAR_HEIGHT, (ms / axis.max) * plotHeight))
    return {
      date: day.date,
      ms,
      x: round(slotX + (slotWidth - barWidth) / 2),
      y: round(plot.bottom - barHeight),
      width: round(barWidth),
      height: round(barHeight),
      slotX: round(slotX),
      slotWidth: round(slotWidth),
    }
  })

  const yLabels = axis.ticks.map((tick) => ({
    ...tick,
    y: round(plot.bottom - (tick.value / axis.max) * plotHeight),
  }))

  const indexes = labeledIndexes(days, weekStart)
  const xLabels = indexes.map((i): XLabel => {
    const bar = bars[i]!
    return {
      date: bar.date,
      x: round(bar.slotX + slotWidth / 2),
      text: labelText(days, i, indexes, locale),
      today: bar.date === today,
    }
  })

  return { width, height, plot, axis, bars, yLabels, xLabels, tick: TICK }
}
