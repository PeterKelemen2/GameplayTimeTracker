import { browserHistory } from '@gtt/ui/router'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, vi } from 'vitest'
import App from '../App.vue'
import { createCloudRouter } from '../app'
import { resetServerInfo } from '../stores/serverInfo'
import { resetSession } from '../stores/session'
import { settle } from './dom'

let mounted: VueWrapper | null = null

/** Opens the whole app at `path` in jsdom's address bar, with the guard, and waits until it settles. */
export async function mountApp(path = '/') {
  window.history.replaceState(null, '', path)
  const router = createCloudRouter(browserHistory())
  mounted = mount(App, { global: { plugins: [router] }, attachTo: document.body })
  // The first navigation: the guard's requests, and the lazy import of a page.
  await router.start()
  await settle()
  await flushPromises()
  return { router, wrapper: mounted }
}

/** Resets everything that lives outside a component: the stores, the global fetch, the page. */
export function setupApp(): void {
  beforeEach(() => {
    resetSession()
    resetServerInfo()
  })
  afterEach(() => {
    mounted?.unmount()
    mounted = null
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
    document.body.replaceChildren()
    document.title = ''
  })
}

/** Where the address bar points. */
export const where = (): string => window.location.pathname + window.location.search
