import { describe, expect, it } from 'vitest'
import { eachDay, rangeOf, type WeekStart } from './dates'
import {
  CHART_HEIGHT,
  CHART_WIDTH,
  labeledIndexes,
  layoutBars,
  niceAxis,
  type ChartDay,
} from './layout'

const MINUTE = 60_000
const HOUR = 3_600_000

const days = (from: string, to: string, ms: (index: number) => number = () => 0): ChartDay[] =>
  eachDay({ from, to }).map((date, i) => ({ date, ms: ms(i) }))

const WEEK = days('2026-12-14', '2026-12-20') // Monday to Sunday
const MONTH = days('2026-11-01', '2026-11-30')
const YEAR_366 = days('2028-01-01', '2028-12-31')

describe('niceAxis', () => {
  it('counts in whole hours from an hour up, and in whole minutes below it', () => {
    expect(niceAxis(3 * HOUR + 40 * MINUTE).ticks.map((t) => t.label)).toEqual([
      '0',
      '1 h',
      '2 h',
      '3 h',
      '4 h',
    ])
    expect(niceAxis(40 * MINUTE).ticks.map((t) => t.label)).toEqual([
      '0',
      '10 m',
      '20 m',
      '30 m',
      '40 m',
    ])
    expect(niceAxis(7 * MINUTE).ticks.map((t) => t.label)).toEqual([
      '0',
      '2 m',
      '4 m',
      '6 m',
      '8 m',
    ])
  })

  it('ends at a round number above the highest value, with at most five labels', () => {
    for (const ms of [
      1,
      1000,
      MINUTE,
      59 * MINUTE,
      HOUR,
      HOUR + 1,
      5 * HOUR,
      11 * HOUR,
      23 * HOUR,
      25 * HOUR,
      100 * HOUR,
      1000 * HOUR,
      Number.MAX_SAFE_INTEGER,
    ]) {
      const axis = niceAxis(ms)
      expect(axis.ticks.length, `${ms} ms`).toBeLessThanOrEqual(5)
      expect(axis.ticks.length, `${ms} ms`).toBeGreaterThanOrEqual(2)
      expect(axis.max, `${ms} ms`).toBeGreaterThanOrEqual(ms)
      expect(axis.max).toBe(axis.ticks[axis.ticks.length - 1]!.value)
      expect(axis.ticks[0]).toEqual({ value: 0, label: '0' })
      // Evenly spaced, in whole minutes.
      const step = axis.ticks[1]!.value
      expect(step % MINUTE).toBe(0)
      axis.ticks.forEach((tick, i) => expect(tick.value).toBe(i * step))
    }
  })

  it('never uses minutes and hours on one axis', () => {
    for (let minutes = 1; minutes <= 2000; minutes += 7) {
      const labels = niceAxis(minutes * MINUTE)
        .ticks.slice(1)
        .map((t) => t.label)
      expect(new Set(labels.map((l) => l.slice(-1))).size, `${minutes} min`).toBe(1)
    }
  })

  it('has an axis of four hours when there is nothing to draw', () => {
    for (const ms of [0, -5, Number.NaN, Number.NEGATIVE_INFINITY, Number.POSITIVE_INFINITY]) {
      const axis = niceAxis(ms)
      expect(axis.max).toBe(4 * HOUR)
      expect(axis.ticks.map((t) => t.label)).toEqual(['0', '1 h', '2 h', '3 h', '4 h'])
    }
  })

  it('reaches a day of 25 hours, the longest a local day gets (ADR 0022)', () => {
    const axis = niceAxis(25 * HOUR)
    expect(axis.max).toBe(32 * HOUR)
    expect(axis.ticks.map((t) => t.label)).toEqual(['0', '8 h', '16 h', '24 h', '32 h'])
  })
})

/** The texts of the x labels of a chart of these days, in English. */
const labelTexts = (list: ChartDay[], weekStart: WeekStart = 'monday') =>
  layoutBars(list, undefined, undefined, { weekStart, locale: 'en-US' }).xLabels.map((l) => l.text)

const labeledDates = (list: ChartDay[], weekStart: WeekStart = 'monday') =>
  labeledIndexes(list, weekStart).map((i) => list[i]!.date)

describe('labeledIndexes', () => {
  it('labels every day up to 14 days', () => {
    expect(labeledDates(WEEK)).toHaveLength(7)
    expect(labeledDates(days('2026-12-01', '2026-12-14'))).toHaveLength(14)
    expect(labeledDates([])).toEqual([])
    expect(labeledDates(days('2026-12-01', '2026-12-01'))).toEqual(['2026-12-01'])
  })

  it('then labels the first day of each week, by the week start', () => {
    expect(labeledDates(MONTH, 'monday')).toEqual([
      '2026-11-02',
      '2026-11-09',
      '2026-11-16',
      '2026-11-23',
      '2026-11-30',
    ])
    expect(labeledDates(MONTH, 'sunday')).toEqual([
      '2026-11-01',
      '2026-11-08',
      '2026-11-15',
      '2026-11-22',
      '2026-11-29',
    ])
    expect(labeledDates(MONTH, 'saturday')).toEqual([
      '2026-11-07',
      '2026-11-14',
      '2026-11-21',
      '2026-11-28',
    ])
    expect(labeledDates(days('2026-12-01', '2026-12-15'), 'monday')).toEqual([
      '2026-12-07',
      '2026-12-14',
    ])
  })

  it('then labels the first day of each month', () => {
    expect(labeledDates(YEAR_366)).toHaveLength(12)
    expect(labeledDates(YEAR_366)[0]).toBe('2028-01-01')
    expect(labeledDates(YEAR_366)[11]).toBe('2028-12-01')
    // 93 days is the first range that has month labels.
    expect(labeledDates(days('2026-12-15', '2027-03-17'))).toEqual([
      '2027-01-01',
      '2027-02-01',
      '2027-03-01',
    ])
    expect(labeledDates(days('2026-12-15', '2027-03-16'), 'monday').length).toBeGreaterThan(10) // 92 days: weeks
  })
})

describe('layoutBars', () => {
  it('draws nothing for no data, but still has an axis', () => {
    const layout = layoutBars([])
    expect(layout.bars).toEqual([])
    expect(layout.xLabels).toEqual([])
    expect(layout.axis.max).toBe(4 * HOUR)
    expect(layout.yLabels.map((l) => l.label)).toEqual(['0', '1 h', '2 h', '3 h', '4 h'])
    expect(layout.width).toBe(CHART_WIDTH)
    expect(layout.height).toBe(CHART_HEIGHT)
  })

  it('has one bar, centered in the plot and no wider than a bar can be, for one day', () => {
    const layout = layoutBars([{ date: '2026-12-14', ms: 2 * HOUR }], 400, 200)
    const [bar] = layout.bars
    expect(layout.bars).toHaveLength(1)
    const { left, right, top, bottom } = layout.plot
    expect(bar!.slotX).toBe(left)
    expect(bar!.slotWidth).toBe(right - left)
    expect(bar!.width).toBe(48)
    expect(bar!.x + bar!.width / 2).toBeCloseTo((left + right) / 2, 1)
    // 2 h on an axis of 0 to 2 h fills the plot.
    expect(layout.axis.max).toBe(2 * HOUR)
    expect(bar!.y).toBe(top)
    expect(bar!.y + bar!.height).toBe(bottom)
    expect(layout.xLabels.map((l) => l.text)).toHaveLength(1)
  })

  it('gives each day its slot, in order, with the bars inside the plot', () => {
    const layout = layoutBars(WEEK.map((d, i) => ({ ...d, ms: (i + 1) * 30 * MINUTE })))
    const { left, right, top, bottom } = layout.plot
    expect(layout.bars.map((b) => b.date)).toEqual(WEEK.map((d) => d.date))
    layout.bars.forEach((bar, i) => {
      expect(bar.ms).toBe((i + 1) * 30 * MINUTE)
      expect(bar.x).toBeGreaterThanOrEqual(bar.slotX)
      expect(bar.x + bar.width).toBeLessThanOrEqual(bar.slotX + bar.slotWidth + 0.01)
      expect(bar.x).toBeGreaterThanOrEqual(left)
      expect(bar.x + bar.width).toBeLessThanOrEqual(right + 0.01)
      expect(bar.y).toBeGreaterThanOrEqual(top)
      expect(bar.y + bar.height).toBeCloseTo(bottom, 1)
    })
    // Each slot is right of the one before, and longer play makes a taller bar.
    layout.bars.slice(1).forEach((bar, i) => {
      const before = layout.bars[i]!
      expect(bar.slotX).toBeGreaterThan(before.slotX)
      expect(bar.height).toBeGreaterThan(before.height)
    })
    // Heights are in proportion: 3.5 h is the highest, and the axis ends at 4 h.
    expect(layout.axis.max).toBe(4 * HOUR)
    const high = layout.bars[6]!
    expect(high.height).toBeCloseTo(((3.5 * HOUR) / (4 * HOUR)) * (bottom - top), 1)
  })

  it('fits 366 bars, none of them wider than its slot or outside the plot', () => {
    const layout = layoutBars(YEAR_366.map((d, i) => ({ ...d, ms: (i % 5) * HOUR })))
    expect(layout.bars).toHaveLength(366)
    const { left, right } = layout.plot
    for (const bar of layout.bars) {
      expect(bar.width).toBeGreaterThan(0)
      expect(bar.width).toBeLessThan(bar.slotWidth)
      expect(bar.x).toBeGreaterThanOrEqual(left)
      expect(bar.x + bar.width).toBeLessThanOrEqual(right + 0.01)
    }
    // One label for each month, and none of them beyond the plot.
    expect(layout.xLabels).toHaveLength(12)
    expect(layout.xLabels.every((l) => l.x >= left && l.x <= right)).toBe(true)
    // The slots tile the plot.
    expect(layout.bars[365]!.slotX + layout.bars[365]!.slotWidth).toBeCloseTo(right, 0)
  })

  it('shows a day of 25 hours in full, below the top of the plot', () => {
    const list = days('2026-10-25', '2026-10-31')
    list[0] = { date: '2026-10-25', ms: 25 * HOUR } // The day the clocks go back.
    list[1] = { date: '2026-10-26', ms: 3 * HOUR }
    const layout = layoutBars(list)
    const [long, short] = layout.bars
    expect(layout.axis.max).toBe(32 * HOUR)
    expect(long!.y).toBeGreaterThanOrEqual(layout.plot.top)
    expect(long!.height).toBeCloseTo((25 / 32) * (layout.plot.bottom - layout.plot.top), 1)
    expect(long!.height / short!.height).toBeCloseTo(25 / 3, 1)
    expect(layout.yLabels.map((l) => l.label)).toEqual(['0', '8 h', '16 h', '24 h', '32 h'])
  })

  it('draws no bar when nothing was played, and a visible one for the smallest playtime', () => {
    const empty = layoutBars(WEEK)
    expect(empty.axis.max).toBe(4 * HOUR)
    expect(empty.bars.map((b) => b.height)).toEqual([0, 0, 0, 0, 0, 0, 0])
    expect(empty.bars.map((b) => b.y)).toEqual(Array(7).fill(empty.plot.bottom))

    const tiny = layoutBars(
      WEEK.map((d, i) => ({ ...d, ms: i === 0 ? 1 : i === 1 ? 10 * HOUR : 0 })),
    )
    expect(tiny.bars[0]!.height).toBe(1) // 1 ms among 10 h still shows.
    expect(tiny.bars[2]!.height).toBe(0)
  })

  it('treats a negative, infinite or missing number as no playtime', () => {
    const layout = layoutBars([
      { date: '2026-12-14', ms: -5 * HOUR },
      { date: '2026-12-15', ms: Number.NaN },
      { date: '2026-12-16', ms: Number.POSITIVE_INFINITY },
      { date: '2026-12-17', ms: HOUR },
    ])
    expect(layout.bars.map((b) => b.ms)).toEqual([0, 0, 0, HOUR])
    expect(layout.bars.map((b) => b.height > 0)).toEqual([false, false, false, true])
    for (const bar of layout.bars) {
      expect([bar.x, bar.y, bar.width, bar.height].every(Number.isFinite)).toBe(true)
    }
  })

  it('puts the y labels on a line each, from the bottom of the plot to its top', () => {
    const layout = layoutBars(WEEK.map((d) => ({ ...d, ms: 2 * HOUR })))
    expect(layout.yLabels[0]!.y).toBe(layout.plot.bottom)
    expect(layout.yLabels[layout.yLabels.length - 1]!.y).toBe(layout.plot.top)
    const ys = layout.yLabels.map((l) => l.y)
    expect(ys.toSorted((a, b) => b - a)).toEqual(ys) // Going up the page.
  })

  it('marks the label of today, and only that one', () => {
    const layout = layoutBars(WEEK, undefined, undefined, { today: '2026-12-16', locale: 'en-US' })
    expect(layout.xLabels.filter((l) => l.today).map((l) => l.date)).toEqual(['2026-12-16'])
    const none = layoutBars(WEEK, undefined, undefined, { today: '2027-01-01' })
    expect(none.xLabels.some((l) => l.today)).toBe(false)
    expect(layoutBars(WEEK).xLabels.some((l) => l.today)).toBe(false)
  })

  it('writes the labels as the chart needs them: days, weeks, then months', () => {
    expect(labelTexts(WEEK)).toEqual([
      'Mon 14',
      'Tue 15',
      'Wed 16',
      'Thu 17',
      'Fri 18',
      'Sat 19',
      'Sun 20',
    ])
    expect(labelTexts(MONTH)).toEqual(['2 Nov', '9 Nov', '16 Nov', '23 Nov', '30 Nov'])
    expect(labelTexts(MONTH, 'saturday')).toEqual(['7 Nov', '14 Nov', '21 Nov', '28 Nov'])
    expect(labelTexts(YEAR_366)[0]).toBe('Jan 2028')
    expect(labelTexts(YEAR_366)[1]).toBe('Feb')
    // A year and a few days has two Decembers: the January and the first label carry their year.
    const long = days('2026-12-01', '2027-12-01')
    const labels = labelTexts(long)
    expect(labels[0]).toBe('Dec 2026')
    expect(labels[1]).toBe('Jan 2027')
    expect(labels[labels.length - 1]).toBe('Dec')
  })

  it('puts each label in the middle of its slot', () => {
    const layout = layoutBars(WEEK)
    for (const label of layout.xLabels) {
      const bar = layout.bars.find((b) => b.date === label.date)!
      expect(label.x).toBeCloseTo(bar.slotX + bar.slotWidth / 2, 1)
    }
  })

  it('is a pure function: the same days give the same numbers, and the input stays as it was', () => {
    const input = YEAR_366.map((d, i) => ({ ...d, ms: (i % 7) * HOUR }))
    const copy = structuredClone(input)
    expect(layoutBars(input)).toEqual(layoutBars(copy))
    expect(input).toEqual(copy)
  })

  it('works with the days of every range the page offers', () => {
    for (const kind of ['week', 'month', 'year'] as const) {
      const range = rangeOf(kind, '2028-03-10', 'monday')
      const layout = layoutBars(eachDay(range).map((date) => ({ date, ms: HOUR })))
      expect(layout.bars).toHaveLength(eachDay(range).length)
      expect(layout.xLabels.length).toBeGreaterThan(0)
      expect(layout.xLabels.length).toBeLessThanOrEqual(14)
    }
  })
})
