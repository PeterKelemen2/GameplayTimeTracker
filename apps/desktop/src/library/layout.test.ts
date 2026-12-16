import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores, startStores } from '../stores'
import { commands, ok, resetCore } from '../test/core'
import { CARDS } from './cards'
import { DEFAULT_LAYOUT, isLayout, LAYOUT_OPTIONS, LAYOUTS, useLayout } from './layout'

vi.mock('../bindings', () => import('../test/core'))

beforeEach(resetCore)
afterEach(resetStores)

describe('isLayout', () => {
  it('accepts the three layouts of the core and nothing else', () => {
    expect(LAYOUTS).toEqual(['horizontal', 'vertical', 'compact'])
    for (const layout of LAYOUTS) expect(isLayout(layout)).toBe(true)
    for (const value of [
      'Horizontal',
      ' compact',
      'diagonal',
      '',
      // Names that exist on every object, which a plain lookup table would answer.
      'constructor',
      '__proto__',
      'toString',
      null,
      undefined,
      1,
      true,
      ['horizontal'],
      { layout: 'horizontal' },
    ]) {
      expect(isLayout(value)).toBe(false)
    }
  })

  it('has a card, a name and a help text for each layout', () => {
    expect(Object.keys(CARDS)).toEqual([...LAYOUTS])
    expect(LAYOUT_OPTIONS.map((o) => o.value)).toEqual([...LAYOUTS])
    for (const option of LAYOUT_OPTIONS) {
      expect(option.label).not.toBe('')
      expect(option.help).not.toBe('')
    }
  })
})

async function layoutFor(values: Record<string, unknown>) {
  commands.settingsGetAll.mockResolvedValue(ok(values))
  await startStores()
  return useLayout()
}

describe('useLayout', () => {
  it('follows the setting', async () => {
    expect((await layoutFor({ 'ui.layout': 'compact' })).value).toBe('compact')
  })

  it('shows the default before the settings load, and for a setting it does not know', async () => {
    commands.settingsGetAll.mockReturnValue(new Promise(() => {}))
    void startStores()
    expect(useLayout().value).toBe(DEFAULT_LAYOUT)
    resetStores()
    for (const stored of ['diagonal', 'constructor', 7, null]) {
      expect((await layoutFor({ 'ui.layout': stored })).value).toBe('horizontal')
      resetStores()
    }
    expect((await layoutFor({})).value).toBe('horizontal')
  })
})
