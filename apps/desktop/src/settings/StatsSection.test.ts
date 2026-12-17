import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { alerts, field, text } from '../test/dom'
import { quietStats } from '../test/stats'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('../stats/timeZone', () => ({ localTimeZone: () => 'UTC' }))

let app: Awaited<ReturnType<typeof mountApp>>

beforeEach(resetCore)
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

async function open(values: Record<string, unknown> = {}): Promise<void> {
  commands.settingsGetAll.mockResolvedValue(ok(values))
  commands.settingsSet.mockResolvedValue(ok(null))
  app = await mountApp('/settings')
}

const NAMES = ['Monday', 'Sunday', 'Saturday']
const radio = (name: string) => field(name).element as HTMLInputElement
const checked = () => NAMES.filter((name) => radio(name).checked)
const group = () =>
  document.querySelector('input[name="gtt-week-start"]')?.closest('[role="radiogroup"]') ?? null

describe('the stats section', () => {
  it('lists the three week starts as one radio group, with a help text each', async () => {
    await open()
    const radios = [...(group()?.querySelectorAll<HTMLInputElement>('input[type="radio"]') ?? [])]
    expect(radios).toHaveLength(3)
    // One name, so the arrow keys move through the group.
    expect(new Set(radios.map((r) => r.name)).size).toBe(1)
    expect(radios.map((r) => r.value).toSorted()).toEqual(['monday', 'saturday', 'sunday'])
    expect(
      document.getElementById(group()?.getAttribute('aria-labelledby') ?? '')?.textContent,
    ).toBe('The first day of the week on the stats page')
    for (const name of NAMES) {
      const describedBy = radio(name).getAttribute('aria-describedby') ?? ''
      expect(document.getElementById(describedBy)?.textContent).not.toBe('')
    }
    expect(text()).toContain('A week runs from Saturday to Friday.')
  })

  it('sits after the images section and before the data section, as frontend.md lists it', async () => {
    await open()
    const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
    expect(headings.indexOf('Data')).toBe(headings.indexOf('Stats') + 1)
    expect(headings.indexOf('Stats')).toBeGreaterThan(headings.indexOf('Layout'))
  })

  it('checks Monday on a new install', async () => {
    await open()
    expect(checked()).toEqual(['Monday'])
  })

  it.each([
    ['sunday', 'Sunday'],
    ['saturday', 'Saturday'],
    ['monday', 'Monday'],
  ])('checks the stored value %s', async (stored, name) => {
    await open({ 'stats.week_start': stored })
    expect(checked()).toEqual([name])
  })

  it('shows Monday for a value that this build does not know', async () => {
    for (const stored of ['friday', 'constructor', 3, null]) {
      await open({ 'stats.week_start': stored })
      expect(checked()).toEqual(['Monday'])
      app.wrapper.unmount()
      resetStores()
    }
    await open()
  })

  it('writes the setting through the core, and nothing else, when a day is picked', async () => {
    await open()
    radio('Sunday').click()
    await flushPromises()
    expect(commands.settingsSet).toHaveBeenCalledTimes(1)
    expect(commands.settingsSet).toHaveBeenCalledWith('stats.week_start', 'sunday')
    expect(alerts()).toEqual([])
  })

  it('shows the stored value after the core confirms, not before', async () => {
    await open()
    let stored!: (value: unknown) => void
    commands.settingsSet.mockReturnValue(new Promise((resolve) => (stored = resolve)))
    radio('Saturday').click()
    await flushPromises()
    expect(checked()).toEqual(['Monday']) // The core has not answered.
    expect(radio('Sunday').disabled).toBe(true) // And a second pick waits.

    commands.settingsGetAll.mockResolvedValue(ok({ 'stats.week_start': 'saturday' }))
    stored(ok(null))
    await flushPromises()
    expect(checked()).toEqual(['Saturday'])
    expect(radio('Sunday').disabled).toBe(false)
  })

  it('follows a change that comes from elsewhere', async () => {
    await open()
    commands.settingsGetAll.mockResolvedValue(ok({ 'stats.week_start': 'sunday' }))
    emit('settings-changed', { keys: ['stats.week_start'] })
    await flushPromises()
    expect(checked()).toEqual(['Sunday'])
  })

  it('shows a refusal of the core, and the radios go back to what is stored', async () => {
    await open({ 'stats.week_start': 'sunday' })
    commands.settingsSet.mockResolvedValue(fail('settings.invalid_value', 'not a day of the week'))
    radio('Saturday').click()
    await flushPromises()
    expect(alerts()).toEqual(['not a day of the week'])
    expect(checked()).toEqual(['Sunday'])
    expect(radio('Saturday').checked).toBe(false)

    // The next pick clears the message.
    commands.settingsSet.mockResolvedValue(ok(null))
    radio('Monday').click()
    await flushPromises()
    expect(alerts()).toEqual([])
  })

  it('writes nothing when the day in use is picked again', async () => {
    await open({ 'stats.week_start': 'saturday' })
    radio('Saturday').click()
    await flushPromises()
    expect(commands.settingsSet).not.toHaveBeenCalled()
    expect(checked()).toEqual(['Saturday'])
  })

  it('changes the week on the stats page behind it', async () => {
    quietStats()
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
    vi.setSystemTime(new Date('2026-12-31T12:00:00Z'))
    try {
      await open()
      radio('Saturday').click()
      commands.settingsGetAll.mockResolvedValue(ok({ 'stats.week_start': 'saturday' }))
      await flushPromises()
      await app.router.push('stats')
      await flushPromises()
      expect(commands.statsDaily).toHaveBeenLastCalledWith('2026-12-26', '2027-01-01', 'UTC', null)
    } finally {
      vi.useRealTimers()
    }
  })
})
