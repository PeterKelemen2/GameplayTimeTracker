import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, emit, ok, resetCore } from '../test/core'
import { link } from '../test/dom'
import { cloudStatus } from './fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(resetCore)
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

const indicator = (): HTMLElement | null => document.querySelector('.cloud-indicator')

describe('the header indicator', () => {
  it('shows nothing without an account or without waiting changes', async () => {
    app = await mountApp('/')
    expect(indicator()).toBeNull()
  })

  it('shows the waiting changes at start and follows cloud-sync-changed', async () => {
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus({ pending_changes: 1 })))
    app = await mountApp('/')
    expect(indicator()?.textContent).toBe('1 change waiting')
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus({ pending_changes: 5 })))
    emit('cloud-sync-changed', { pending: 5 })
    await flushPromises()
    expect(indicator()?.textContent).toBe('5 changes waiting')
    commands.cloudStatus.mockResolvedValue(ok(cloudStatus({ pending_changes: 0 })))
    emit('cloud-sync-changed', { pending: 0 })
    await flushPromises()
    expect(indicator()).toBeNull()
  })

  it('shows Re-pair needed, and the link goes to Settings', async () => {
    commands.cloudStatus.mockResolvedValue(
      ok(cloudStatus({ status: 'needs_reauth', pending_changes: 2 })),
    )
    app = await mountApp('/')
    expect(indicator()?.textContent).toBe('Re-pair needed')
    await link('Re-pair needed').trigger('click')
    await flushPromises()
    expect(app.router.route.name).toBe('settings')
  })
})
