import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installNavigationShortcuts } from './navigation'
import { resetStores } from './stores'
import { mountApp } from './test/app'
import { commands, ok, resetCore } from './test/core'
import { detail, game } from './test/fixtures'
import { link, text } from './test/dom'

vi.mock('./bindings', () => import('./test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
let removeShortcuts: () => void

beforeEach(async () => {
  resetCore()
  commands.gamesList.mockResolvedValue(ok([game({ id: 'g1', name: 'Hades' })]))
  commands.gamesGet.mockResolvedValue(ok(detail({ name: 'Hades' })))
  app = await mountApp('/')
  removeShortcuts = installNavigationShortcuts(app.router)
})
afterEach(() => {
  removeShortcuts()
  app.wrapper.unmount()
  resetStores()
})

const press = async (init: KeyboardEventInit) => {
  window.dispatchEvent(new KeyboardEvent('keydown', { cancelable: true, ...init }))
  await flushPromises()
}

it('opens a game from the library, goes back with Alt+Left and forward with Alt+Right', async () => {
  expect(app.router.route.name).toBe('library')
  await link(/Hades/).trigger('click')
  await flushPromises()
  expect(app.router.route.name).toBe('game')
  expect(text()).toContain('Process matchers')

  await press({ key: 'ArrowLeft', altKey: true })
  expect(app.router.route.name).toBe('library')
  expect(text()).toContain('Add game')

  await press({ key: 'ArrowRight', altKey: true })
  expect(app.router.route.name).toBe('game')
  expect(text()).toContain('Process matchers')
})

it('goes back with the mouse back button', async () => {
  await link(/Hades/).trigger('click')
  await flushPromises()
  window.dispatchEvent(new MouseEvent('mouseup', { button: 3, cancelable: true }))
  await flushPromises()
  expect(app.router.route.name).toBe('library')
})

it('stays on the library when there is nothing to go back to', async () => {
  await press({ key: 'ArrowLeft', altKey: true })
  expect(app.router.route.name).toBe('library')
  expect(text()).toContain('Add game')
})
