// browserHistory against jsdom's History API. Each router keeps its popstate listener for the rest of
// the file, so every test removes its guard before it ends.
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h } from 'vue'
import { browserHistory } from './history.ts'
import { createRouter, defineRoutes } from './router.ts'

const view = defineComponent({ render: () => h('p') })
const routes = defineRoutes({
  library: { path: '/', component: view },
  game: { path: '/games/:id', component: view },
  missing: { path: '/404', component: view },
})

/** Resolves after the next popstate and the work its listeners start. */
const popped = () =>
  new Promise<void>((resolve) =>
    window.addEventListener('popstate', () => setTimeout(resolve, 0), { once: true }),
  )

async function setup(url: string, base?: string) {
  window.history.replaceState(null, '', url)
  const router = createRouter({
    routes,
    history: browserHistory({ base }),
    notFound: 'missing',
    onError: () => {},
  })
  await router.start()
  return router
}

beforeEach(() => window.history.replaceState(null, '', '/'))

describe('browserHistory', () => {
  it('reads a deep link on start', async () => {
    const router = await setup('/app/games/42?tab=stats#top', '/app/')
    expect(router.route).toEqual({ name: 'game', params: { id: '42' }, path: '/games/42' })
    expect(window.location.search).toBe('?tab=stats') // The first navigation writes nothing.
  })

  it('works without a base', async () => {
    const router = await setup('/games/%C3%A9')
    expect(router.route.params).toEqual({ id: 'é' })
    expect(router.href('library')).toBe('/')
  })

  it('builds hrefs and writes URLs with the base', async () => {
    const router = await setup('/app', '/app')
    expect(router.route.name).toBe('library')
    expect(router.href('game', { id: 'a b' })).toBe('/app/games/a%20b')
    expect(router.href('library')).toBe('/app/')
    await router.push('game', { id: 'a/b' })
    expect(window.location.pathname).toBe('/app/games/a%2Fb')
    await router.replace('library')
    expect(window.location.pathname).toBe('/app/')
  })

  it('sends paths outside the base and malformed paths to notFound', async () => {
    expect((await setup('/other/games/1', '/app')).route.name).toBe('missing')
    expect((await setup('/application', '/app')).route.name).toBe('missing')
    expect((await setup('/games/%E0%A4%A')).route).toEqual({
      name: 'missing',
      params: {},
      path: '/games/%E0%A4%A',
    })
  })

  it('follows back and forward through popstate', async () => {
    const router = await setup('/app/', '/app')
    await router.push('game', { id: '1' })
    await router.push('game', { id: '2' })
    const back = popped()
    router.back()
    await back
    expect(router.route.path).toBe('/games/1')
    const forward = popped()
    window.history.forward()
    await forward
    expect(router.route.path).toBe('/games/2')
  })

  it('restores the URL when a back step is cancelled', async () => {
    const router = await setup('/app/', '/app')
    await router.push('game', { id: '1' })
    await router.push('game', { id: '2' })
    const stop = router.beforeEach(() => false)
    const seen: string[] = []
    const record = () => seen.push(window.location.pathname)
    window.addEventListener('popstate', record)
    window.history.back()
    await vi.waitFor(() => expect(seen).toEqual(['/app/games/1', '/app/games/2']))
    window.removeEventListener('popstate', record)
    expect(window.location.pathname).toBe('/app/games/2')
    expect(router.route.path).toBe('/games/2')
    stop()
    const again = popped()
    window.history.back()
    await again
    expect(router.route.path).toBe('/games/1')
  })
})
