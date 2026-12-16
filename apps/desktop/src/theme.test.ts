import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { commands, emit, ok, resetCore } from './test/core'
import { resetStores, startStores } from './stores'
import { startTheme } from './theme'

vi.mock('./bindings', () => import('./test/core'))

const root = document.documentElement
const token = (name: string) => root.style.getPropertyValue(name)

let stopTheme: () => void
beforeEach(() => {
  resetCore()
  root.removeAttribute('style')
})
afterEach(() => {
  stopTheme()
  resetStores()
})

it('applies the default theme before the settings load', () => {
  stopTheme = startTheme()
  expect(token('--color-background')).not.toBe('')
  expect(token('--card-background')).toContain('linear-gradient')
  expect(token('--motion-scale')).toBe('1')
})

it('turns motion off when ui.reduced_motion is on, and back on when it changes', async () => {
  commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
  stopTheme = startTheme()
  await startStores()
  expect(token('--motion-scale')).toBe('0')

  commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': false }))
  emit('settings-changed', { keys: ['ui.reduced_motion'] })
  await flushPromises()
  expect(token('--motion-scale')).toBe('1')
})
