import { LIGHT_THEME } from '@gtt/ui/theme'
import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import {
  commands,
  emit,
  fail,
  LIGHT_ID,
  listenerCount,
  ok,
  resetCore,
  systemDark,
} from './test/core'
import { resetStores, startStores } from './stores'
import { setThemePreview, startTheme } from './theme'

vi.mock('./bindings', () => import('./test/core'))

const root = document.documentElement
const token = (name: string) => root.style.getPropertyValue(name)

function systemLight() {
  return {
    ...systemDark(),
    resolved_id: LIGHT_ID,
    name: 'Light',
    color_scheme: 'light' as const,
    document: structuredClone(LIGHT_THEME) as unknown,
  }
}

/** A promise the test resolves by hand. */
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

let stopTheme: () => void
beforeEach(() => {
  resetCore()
  root.removeAttribute('style')
})
afterEach(() => {
  stopTheme()
  setThemePreview(null)
  resetStores()
  vi.restoreAllMocks()
})

it('applies Dark at once, before the core answers', () => {
  commands.themesActive.mockReturnValue(new Promise(() => {}))
  stopTheme = startTheme()
  expect(token('--color-background')).toBe('#1e2030')
  expect(token('--card-background')).toContain('linear-gradient')
  expect(token('--motion-scale')).toBe('1')
  expect(root.style.getPropertyValue('color-scheme')).toBe('dark')
})

it('applies the active theme from the core, with its color scheme', async () => {
  commands.themesActive.mockResolvedValue(ok(systemLight()))
  stopTheme = startTheme()
  await flushPromises()
  expect(commands.themesActive).toHaveBeenCalledTimes(1)
  expect(token('--color-background')).toBe('#f3f5fa')
  expect(token('--color-text')).toBe('#1e2030')
  expect(root.style.getPropertyValue('color-scheme')).toBe('light')
})

it('applies the theme again on theme-changed and on core-resync', async () => {
  stopTheme = startTheme()
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')

  commands.themesActive.mockResolvedValue(ok(systemLight()))
  emit('theme-changed', { mode: 'system', resolved_id: LIGHT_ID, color_scheme: 'light' })
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')

  commands.themesActive.mockResolvedValue(ok(systemDark()))
  emit('core-resync')
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')
  expect(commands.themesActive).toHaveBeenCalledTimes(3)
})

it('normalises the document again: nothing from IPC reaches CSS unchecked', async () => {
  const hostile = systemDark()
  const document = hostile.document as { colors: Record<string, unknown> }
  document.colors['text'] = 'red; background: url(https://attacker.example)'
  document.colors['background'] = '#FFFFFF'
  document.colors['sidebar'] = '#000'
  commands.themesActive.mockResolvedValue(ok(hostile))
  stopTheme = startTheme()
  await flushPromises()
  expect(token('--color-background')).toBe('#ffffff')
  // A light background: the bad value comes from Light.
  expect(token('--color-text')).toBe('#1e2030')
  expect(root.style.getPropertyValue('color-scheme')).toBe('light')
  expect(root.getAttribute('style')).not.toContain('url(')
})

it('keeps Dark when the core cannot answer, and keeps a loaded theme when a reload fails', async () => {
  const error = vi.spyOn(console, 'error').mockImplementation(() => {})
  commands.themesActive.mockResolvedValue(fail('internal.database'))
  stopTheme = startTheme()
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')
  expect(error).toHaveBeenCalledTimes(1)

  commands.themesActive.mockResolvedValue(ok(systemLight()))
  emit('theme-changed')
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')

  commands.themesActive.mockRejectedValue(new Error('the IPC bridge broke'))
  emit('core-resync')
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')
  expect(error).toHaveBeenCalledTimes(2)
})

it('ignores an answer that a newer load has overtaken', async () => {
  const slow = deferred<unknown>()
  commands.themesActive.mockReturnValueOnce(slow.promise)
  stopTheme = startTheme()
  await flushPromises()

  commands.themesActive.mockResolvedValueOnce(ok(systemLight()))
  emit('theme-changed')
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')

  slow.resolve(ok(systemDark()))
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')
})

it('turns motion off when ui.reduced_motion is on, and keeps the loaded theme when it changes', async () => {
  commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
  commands.themesActive.mockResolvedValue(ok(systemLight()))
  stopTheme = startTheme()
  await startStores()
  await flushPromises()
  expect(token('--motion-scale')).toBe('0')
  expect(token('--color-background')).toBe('#f3f5fa')

  commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': false }))
  emit('settings-changed', { keys: ['ui.reduced_motion'] })
  await flushPromises()
  expect(token('--motion-scale')).toBe('1')
  expect(token('--color-background')).toBe('#f3f5fa')
})

it('stops listening when stopped, even before the listeners are in place', async () => {
  stopTheme = startTheme()
  stopTheme()
  await flushPromises()
  expect(listenerCount('theme-changed')).toBe(0)
  expect(listenerCount('core-resync')).toBe(0)
  expect(commands.themesActive).not.toHaveBeenCalled()

  stopTheme = startTheme()
  await flushPromises()
  expect(listenerCount('theme-changed')).toBe(1)
  stopTheme()
  expect(listenerCount('theme-changed')).toBe(0)
  commands.themesActive.mockResolvedValue(ok(systemLight()))
  emit('theme-changed')
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')
})

it('shows a preview instead of the active theme, and the active theme again when it is cleared', async () => {
  commands.themesActive.mockResolvedValue(ok(systemDark()))
  stopTheme = startTheme()
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')

  setThemePreview(LIGHT_THEME)
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')
  expect(root.style.getPropertyValue('color-scheme')).toBe('light')

  setThemePreview(null)
  await flushPromises()
  expect(token('--color-background')).toBe('#1e2030')
  expect(root.style.getPropertyValue('color-scheme')).toBe('dark')
})

it('keeps a preview when the active theme is loaded again, and shows the new active theme afterwards', async () => {
  stopTheme = startTheme()
  await flushPromises()
  setThemePreview(LIGHT_THEME)
  await flushPromises()

  commands.themesActive.mockResolvedValue(ok({ ...systemDark(), name: 'Other' }))
  emit('theme-changed')
  emit('core-resync')
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')

  const changed = systemDark()
  const document = changed.document as { colors: Record<string, unknown> }
  document.colors['background'] = '#102030'
  commands.themesActive.mockResolvedValue(ok(changed))
  emit('theme-changed')
  await flushPromises()
  expect(token('--color-background')).toBe('#f3f5fa')
  setThemePreview(null)
  await flushPromises()
  expect(token('--color-background')).toBe('#102030')
})

it('applies a preview through the engine: reduced motion, and normalising', async () => {
  commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
  stopTheme = startTheme()
  await startStores()
  await flushPromises()

  const hostile = structuredClone(LIGHT_THEME) as unknown as { colors: Record<string, unknown> }
  hostile.colors['text'] = 'red; background: url(https://attacker.example)'
  setThemePreview(hostile as never)
  await flushPromises()
  expect(token('--motion-scale')).toBe('0')
  expect(token('--color-background')).toBe('#f3f5fa')
  expect(token('--color-text')).toBe('#1e2030')
  expect(root.getAttribute('style')).not.toContain('url(')
})

it('shows a preview that was set before the theme started', async () => {
  setThemePreview(LIGHT_THEME)
  stopTheme = startTheme()
  expect(token('--color-background')).toBe('#f3f5fa')
})
