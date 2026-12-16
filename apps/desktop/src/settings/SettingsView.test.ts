import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, ok, resetCore } from '../test/core'
import { alerts, link } from '../test/dom'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>

beforeEach(async () => {
  resetCore()
  commands.settingsGetAll.mockResolvedValue(ok({ 'window.close_to_tray': true }))
  commands.settingsSet.mockResolvedValue(ok(null))
  app = await mountApp('/')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

/** The checkbox inside the label with this text. */
function checkbox(label: string): HTMLInputElement {
  const found = [...document.querySelectorAll('label')].find((l) => l.textContent?.includes(label))
  const input = found?.querySelector('input')
  if (!input) throw new Error(`no checkbox "${label}"`)
  return input
}

it('opens from the library and shows the stored values', async () => {
  await link('Settings').trigger('click')
  await flushPromises()
  expect(app.router.route.name).toBe('settings')
  expect(checkbox('Keep running in the tray').checked).toBe(true)
  expect(checkbox('Start hidden in the tray').checked).toBe(false)
})

it('stores a toggled setting through the core', async () => {
  await app.router.push('settings')
  await flushPromises()
  const input = checkbox('Reduce motion')
  input.checked = true
  input.dispatchEvent(new Event('change'))
  await flushPromises()
  expect(commands.settingsSet).toHaveBeenCalledWith('ui.reduced_motion', true)
  expect(alerts()).toEqual([])
})
