import { createRouter, memoryHistory } from '@gtt/ui/router'
import { flushPromises, mount } from '@vue/test-utils'
import App from '../App.vue'
import { routes } from '../routes'
import { startStores } from '../stores'

/**
 * Mounts the whole app on a memory router, with the stores started, and waits until it has settled.
 * `waitForStores: false` is for a test whose core never answers.
 */
export async function mountApp(initialPath = '/', { waitForStores = true } = {}) {
  const router = createRouter({
    routes,
    history: memoryHistory(initialPath),
    onError: (error) => {
      throw error
    },
  })
  if (waitForStores) await startStores()
  else void startStores()
  const wrapper = mount(App, { global: { plugins: [router] }, attachTo: document.body })
  await flushPromises()
  return { router, wrapper }
}
