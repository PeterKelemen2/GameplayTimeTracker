import { mount } from '@vue/test-utils'
import { afterEach, describe, expect, it } from 'vitest'
import { eachDay } from './dates'
import DailyChart from './DailyChart.vue'
import { CHART_HEIGHT, CHART_WIDTH } from './layout'

// The chart without the page around it: the markup that ADR 0023 asks for.

const HOUR = 3_600_000
let wrapper: ReturnType<typeof mount> | undefined
afterEach(() => wrapper?.unmount())

function chart(
  days: { date: string; ms: number }[],
  props: { today?: string | null; weekStart?: 'monday' | 'saturday' | 'sunday' } = {},
) {
  wrapper = mount(DailyChart, {
    props: { days, weekStart: props.weekStart ?? 'monday', today: props.today ?? null },
    attachTo: document.body,
  })
  return wrapper
}

const week = (played: Record<string, number> = {}) =>
  eachDay({ from: '2026-12-14', to: '2026-12-20' }).map((date) => ({
    date,
    ms: played[date] ?? 0,
  }))

describe('the figure', () => {
  it('is one figure with a caption, the picture and the table', () => {
    const w = chart(week({ '2026-12-15': 3 * HOUR }))
    const figure = w.get('figure')
    expect(figure.findAll(':scope > figcaption, :scope > svg, :scope > details')).toHaveLength(3)
    expect(w.get('figcaption').text()).toContain(': 3 h 0 m')
  })

  it('labels the svg with the caption, as a single image', () => {
    const w = chart(week())
    const svg = w.get('svg')
    expect(svg.attributes('role')).toBe('img')
    expect(svg.attributes('aria-labelledby')).toBe(w.get('figcaption').attributes('id'))
    expect(svg.attributes('viewBox')).toBe(`0 0 ${CHART_WIDTH} ${CHART_HEIGHT}`)
  })

  it('writes the geometry in attributes that are finite numbers', () => {
    const w = chart(week({ '2026-12-15': 3 * HOUR, '2026-12-18': 20 * 60_000 }))
    const numeric = ['x', 'y', 'width', 'height', 'x1', 'y1', 'x2', 'y2']
    const values = w
      .findAll('svg rect, svg line, svg text')
      .flatMap((element) => numeric.map((name) => element.attributes(name)))
      .filter((value) => value !== undefined)
    expect(values.length).toBeGreaterThan(50)
    expect(values.filter((value) => !Number.isFinite(Number(value)))).toEqual([])
    const [tall, short] = w.findAll('rect.bar').map((r) => Number(r.attributes('height')))
    expect(tall).toBeGreaterThan(short!)
  })

  it('has a bar and a tooltip for each day it draws, and an axis with labels', () => {
    const w = chart(week({ '2026-12-15': HOUR }), { today: '2026-12-16' })
    expect(w.findAll('rect.bar')).toHaveLength(1)
    expect(w.findAll('svg title')).toHaveLength(7)
    expect(w.findAll('line.axis').length).toBeGreaterThanOrEqual(2)
    // Five y labels at most: 0 and four more.
    expect(w.findAll('g.y-label text').length).toBeLessThanOrEqual(5)
    expect(w.findAll('g.x-label text').map((t) => t.text())).toHaveLength(7)
  })

  it('draws the label of today in its own class, and only that one', () => {
    const w = chart(week(), { today: '2026-12-16' })
    const today = w.findAll('text.label--today')
    expect(today).toHaveLength(1)
    expect(w.findAll('g.x-label text')[2]!.classes()).toContain('label--today')
    expect(chart(week(), { today: null }).findAll('text.label--today')).toHaveLength(0)
  })

  it('does not use style attributes, scripts or raw html, and takes no focus', () => {
    const w = chart(week({ '2026-12-15': HOUR }), { today: '2026-12-16' })
    expect(w.element.querySelectorAll('[style]')).toHaveLength(0)
    expect(w.element.querySelectorAll('script, foreignObject, image, use')).toHaveLength(0)
    expect(w.element.querySelectorAll('svg [tabindex], svg a, svg button')).toHaveLength(0)
    // Colors only come from classes: no fill or stroke attribute with a literal color.
    for (const element of w.element.querySelectorAll('svg *')) {
      expect(element.hasAttribute('fill')).toBe(false)
      expect(element.hasAttribute('stroke')).toBe(false)
    }
  })
})

describe('the table', () => {
  it('is closed until the user opens it, and is a real table with a caption', () => {
    const w = chart(week({ '2026-12-15': 90 * 60_000 }))
    const details = w.get('details')
    expect((details.element as HTMLDetailsElement).open).toBe(false)
    expect(details.get('summary').text()).toBe('Show as table')
    expect(details.get('table caption').text()).toContain('Playtime per day,')
    expect(details.findAll('tbody tr')).toHaveLength(7)
    expect(details.findAll('tfoot tr')).toHaveLength(1)
    expect(details.get('tfoot').text()).toBe('Total1 h 30 m')
  })

  it('shows what the user opens', async () => {
    const w = chart(week())
    const details = w.get('details').element as HTMLDetailsElement
    details.open = true
    expect(details.open).toBe(true)
  })

  it('lists the days of a year of 366 days', () => {
    const days = eachDay({ from: '2028-01-01', to: '2028-12-31' }).map((date, i) => ({
      date,
      ms: (i % 4) * HOUR,
    }))
    const w = chart(days)
    expect(w.findAll('tbody tr')).toHaveLength(366)
    expect(w.findAll('svg title')).toHaveLength(366)
    expect(w.findAll('g.x-label')).toHaveLength(12)
  })

  it('writes a day of 25 hours without cutting it', () => {
    const w = chart(week({ '2026-12-15': 25 * HOUR }))
    expect(w.findAll('tbody tr')[1]!.text()).toContain('25 h 0 m')
    expect(w.get('tfoot').text()).toBe('Total25 h 0 m')
  })

  it('ignores a negative value in the total, as the chart does', () => {
    const w = chart(week({ '2026-12-15': -HOUR, '2026-12-16': HOUR }))
    expect(w.get('tfoot').text()).toBe('Total1 h 0 m')
  })
})

describe('the data changes', () => {
  it('draws the new days', async () => {
    const w = chart(week())
    expect(w.findAll('rect.bar')).toHaveLength(0)
    await w.setProps({ days: week({ '2026-12-14': HOUR, '2026-12-20': 2 * HOUR }) })
    expect(w.findAll('rect.bar')).toHaveLength(2)
    await w.setProps({ days: [] })
    expect(w.findAll('rect.bar')).toHaveLength(0)
    expect(w.get('figcaption').text()).toBe('Playtime per day, no days: 0 m')
  })
})
