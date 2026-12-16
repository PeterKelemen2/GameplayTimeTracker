import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, fail, ok, resetCore } from '../test/core'
import { alerts, field, text } from '../test/dom'
import { game } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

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

const radio = (name: string) => field(name).element as HTMLInputElement
const checked = () => ['Horizontal', 'Vertical', 'Compact'].filter((name) => radio(name).checked)

describe('the layout section', () => {
  it('lists the three layouts as one radio group with a help text each', async () => {
    await open()
    const group = document.querySelector('[role="radiogroup"]')
    expect(group?.getAttribute('aria-labelledby')).toBeTruthy()
    expect(document.getElementById(group?.getAttribute('aria-labelledby') ?? '')?.textContent).toBe(
      'How the library shows your games',
    )
    const radios = [...(group?.querySelectorAll<HTMLInputElement>('input[type="radio"]') ?? [])]
    expect(radios).toHaveLength(3)
    // One name, so the arrow keys move through the group.
    expect(new Set(radios.map((r) => r.name)).size).toBe(1)
    for (const name of ['Horizontal', 'Vertical', 'Compact']) {
      const describedBy = radio(name).getAttribute('aria-describedby') ?? ''
      expect(document.getElementById(describedBy)?.textContent).not.toBe('')
    }
    expect(text()).toContain('hero image on the right')
  })

  it('sits after Appearance and before the images section', async () => {
    await open()
    const headings = [...document.querySelectorAll('h2')].map((h) => h.textContent)
    expect(headings.indexOf('Layout')).toBe(headings.indexOf('Appearance') + 1)
  })

  it('checks horizontal on a new install', async () => {
    await open()
    expect(checked()).toEqual(['Horizontal'])
  })

  it('checks the stored layout', async () => {
    await open({ 'ui.layout': 'compact' })
    expect(checked()).toEqual(['Compact'])
  })

  it('writes the setting through the core, and nothing else, when a layout is picked', async () => {
    await open()
    radio('Vertical').click()
    await flushPromises()
    expect(commands.settingsSet).toHaveBeenCalledTimes(1)
    expect(commands.settingsSet).toHaveBeenCalledWith('ui.layout', 'vertical')
    expect(alerts()).toEqual([])
  })

  it('shows the stored value after the core confirms, not before', async () => {
    await open()
    let stored!: (value: unknown) => void
    commands.settingsSet.mockReturnValue(new Promise((resolve) => (stored = resolve)))
    radio('Compact').click()
    await flushPromises()
    expect(checked()).toEqual(['Horizontal']) // The core has not answered.
    expect(radio('Vertical').disabled).toBe(true) // And a second pick waits.

    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': 'compact' }))
    stored(ok(null))
    await flushPromises()
    expect(checked()).toEqual(['Compact'])
    expect(radio('Vertical').disabled).toBe(false)
  })

  it('follows a change that comes from elsewhere', async () => {
    await open()
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': 'vertical' }))
    emit('settings-changed', { keys: ['ui.layout'] })
    await flushPromises()
    expect(checked()).toEqual(['Vertical'])
  })

  it('shows a refusal of the core, and the radios go back to what is stored', async () => {
    await open({ 'ui.layout': 'compact' })
    commands.settingsSet.mockResolvedValue(fail('settings.invalid_value', 'not a known layout'))
    radio('Vertical').click()
    await flushPromises()
    expect(alerts()).toEqual(['not a known layout'])
    expect(checked()).toEqual(['Compact'])
    expect(radio('Vertical').checked).toBe(false)

    // The next pick clears the message.
    commands.settingsSet.mockResolvedValue(ok(null))
    radio('Horizontal').click()
    await flushPromises()
    expect(alerts()).toEqual([])
  })

  it('writes nothing when the layout in use is picked again', async () => {
    await open({ 'ui.layout': 'vertical' })
    radio('Vertical').click()
    await flushPromises()
    expect(commands.settingsSet).not.toHaveBeenCalled()
    expect(checked()).toEqual(['Vertical'])
  })

  it('changes the library behind it: the next visit shows the cards of the new layout', async () => {
    commands.gamesList.mockResolvedValue(ok([game({ name: 'Hades' })]))
    await open()
    radio('Compact').click()
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.layout': 'compact' }))
    await flushPromises()
    await app.router.push('library')
    await flushPromises()
    expect(document.querySelector('ul.cards')?.classList.contains('cards--compact')).toBe(true)
    expect(document.querySelectorAll('.card')).toHaveLength(1)
  })
})
