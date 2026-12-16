import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installNavigationShortcuts } from './navigation'

const router = { back: vi.fn<() => void>(), forward: vi.fn<() => void>() }
let remove: () => void

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  remove = installNavigationShortcuts(router)
})
afterEach(() => {
  remove()
  vi.useRealTimers()
  vi.clearAllMocks()
})

const key = (init: KeyboardEventInit) => {
  const event = new KeyboardEvent('keydown', { cancelable: true, ...init })
  window.dispatchEvent(event)
  return event
}
const mouse = (type: 'mouseup' | 'auxclick', button: number) => {
  const event = new MouseEvent(type, { button, cancelable: true })
  window.dispatchEvent(event)
  return event
}

describe('keyboard', () => {
  it('goes back on Alt+Left and forward on Alt+Right', () => {
    expect(key({ key: 'ArrowLeft', altKey: true }).defaultPrevented).toBe(true)
    expect(router.back).toHaveBeenCalledTimes(1)
    key({ key: 'ArrowRight', altKey: true })
    expect(router.forward).toHaveBeenCalledTimes(1)
  })

  it('ignores the arrows without Alt, and Alt with other keys or modifiers', () => {
    key({ key: 'ArrowLeft' })
    key({ key: 'ArrowLeft', altKey: true, ctrlKey: true })
    key({ key: 'ArrowLeft', altKey: true, shiftKey: true })
    key({ key: 'a', altKey: true })
    expect(router.back).not.toHaveBeenCalled()
    expect(router.forward).not.toHaveBeenCalled()
  })
})

describe('mouse', () => {
  it('goes back on button 3 and forward on button 4', () => {
    mouse('mouseup', 3)
    expect(router.back).toHaveBeenCalledTimes(1)
    vi.runAllTimers()
    mouse('mouseup', 4)
    expect(router.forward).toHaveBeenCalledTimes(1)
  })

  it('works when the webview sends only auxclick', () => {
    mouse('auxclick', 3)
    expect(router.back).toHaveBeenCalledTimes(1)
  })

  it('navigates once when one press sends both mouseup and auxclick', () => {
    mouse('mouseup', 3)
    mouse('auxclick', 3)
    expect(router.back).toHaveBeenCalledTimes(1)
    vi.runAllTimers()
    mouse('mouseup', 3) // The next press counts again.
    expect(router.back).toHaveBeenCalledTimes(2)
  })

  it('ignores the left, middle and right buttons', () => {
    for (const button of [0, 1, 2]) mouse('mouseup', button)
    expect(router.back).not.toHaveBeenCalled()
    expect(router.forward).not.toHaveBeenCalled()
  })
})

it('stops listening when removed', () => {
  remove()
  key({ key: 'ArrowLeft', altKey: true })
  mouse('mouseup', 3)
  expect(router.back).not.toHaveBeenCalled()
})
