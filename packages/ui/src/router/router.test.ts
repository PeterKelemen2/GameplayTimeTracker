import { describe, expect, it, vi } from 'vitest'
import { defineComponent, h, type Component } from 'vue'
import { memoryHistory } from './history.ts'
import { createRouter, defineRoutes, type Guard } from './router.ts'

const view = (text: string) => defineComponent({ name: text, render: () => h('p', text) })
const Library = view('library')
const Game = view('game')

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

const routes = defineRoutes({
  library: { path: '/', component: Library },
  game: { path: '/games/:id', component: Game },
  gameTab: { path: '/games/:id/:tab', component: Game },
  login: { path: '/login', component: view('login') },
})

async function setup(initial = '/', notFound: 'library' | null = 'library') {
  const history = memoryHistory(initial)
  const router = createRouter({
    routes,
    history,
    notFound: notFound ?? undefined,
    onError: () => {},
  })
  await router.start()
  return { router, history }
}

describe('memoryHistory', () => {
  it('keeps a stack of entries with back and forward', () => {
    const history = memoryHistory('/a')
    const onPop = vi.fn<() => void>()
    history.listen(onPop)
    history.push('/b')
    history.push('/c')
    history.go(-2)
    expect([history.location(), history.position()]).toEqual(['/a', 0])
    history.go(-1) // Already at the start: nothing happens.
    expect(onPop).toHaveBeenCalledTimes(1)
    history.go(1)
    history.push('/d') // Drops the forward entry `/c`.
    history.go(1)
    expect([history.location(), history.position()]).toEqual(['/d', 2])
    history.replace('/e')
    expect(history.location()).toBe('/e')
    expect(history.createHref('/x')).toBe('/x')
  })
})

describe('navigation', () => {
  it('starts at the history location', async () => {
    const { router } = await setup('/games/7/stats')
    expect(router.route).toEqual({
      name: 'gameTab',
      params: { id: '7', tab: 'stats' },
      path: '/games/7/stats',
    })
  })

  it('pushes, replaces, and goes back and forward', async () => {
    const { router, history } = await setup()
    expect(await router.push('game', { id: '1' })).toBe('done')
    await router.push('gameTab', { id: '1', tab: 'stats' })
    expect(router.route).toEqual({
      name: 'gameTab',
      params: { id: '1', tab: 'stats' },
      path: '/games/1/stats',
    })
    await router.replace('game', { id: '2' })
    expect([history.location(), history.position()]).toEqual(['/games/2', 2])
    router.back()
    expect(router.route.path).toBe('/games/1')
    router.back()
    expect(router.route.name).toBe('library')
    router.forward()
    expect(router.route.path).toBe('/games/1')
  })

  it('does not stack a push to the current path', async () => {
    const { router, history } = await setup()
    await router.push('game', { id: '1' })
    await router.push('game', { id: '1' })
    expect(history.position()).toBe(1)
  })

  it('encodes params in the path and keeps them decoded in the route', async () => {
    const { router } = await setup()
    await router.push('game', { id: 'a/b c%' })
    expect(router.route.path).toBe('/games/a%2Fb%20c%25')
    expect(router.route.params).toEqual({ id: 'a/b c%' })
    expect(router.href('game', { id: 'é' })).toBe('/games/%C3%A9')
  })

  it('rejects unknown names and bad params instead of throwing synchronously', async () => {
    const { router } = await setup()
    const push = router.push as (name: string, params?: object) => Promise<unknown>
    await expect(push('nope')).rejects.toThrow(/Unknown route "nope"/)
    await expect(push('game', { id: '' })).rejects.toThrow(/param "id"/)
    expect(router.route.name).toBe('library')
  })

  it('sends unknown and malformed paths to notFound, keeping the path', async () => {
    expect((await setup('/nowhere')).router.route).toEqual({
      name: 'library',
      params: {},
      path: '/nowhere',
    })
    expect((await setup('/games/%E0%A4%A')).router.route.name).toBe('library')
  })

  it('gives a null route for unknown paths without notFound', async () => {
    const { router } = await setup('/nowhere', null)
    expect(router.route).toEqual({ name: null, params: {}, path: '/nowhere' })
  })

  it('starts only once', async () => {
    const { router } = await setup()
    expect(router.start()).toBe(router.start())
  })
})

describe('paths that cannot round-trip', () => {
  it('treats a param that decodes to a dot segment as an unknown path', async () => {
    const { router } = await setup('/games/%2E%2E')
    expect(router.route.name).toBe('library')
    expect(router.route.path).toBe('/games/%2E%2E')
  })

  it('refuses route paths with empty segments', () => {
    const bad = defineRoutes({ x: { path: '//x', component: Library } })
    expect(() => createRouter({ routes: bad, history: memoryHistory() })).toThrow(/empty segments/)
  })
})

describe('beforeEach', () => {
  it('passes to and from, and cancels', async () => {
    const { router, history } = await setup()
    const guard = vi.fn<Guard<typeof routes>>(() => false)
    router.beforeEach(guard)
    expect(await router.push('game', { id: '1' })).toBe('cancelled')
    expect(guard).toHaveBeenCalledWith(
      { name: 'game', params: { id: '1' }, path: '/games/1' },
      { name: 'library', params: {}, path: '/' },
    )
    expect([router.route.name, history.position()]).toEqual(['library', 0])
  })

  it('redirects', async () => {
    const { router, history } = await setup()
    router.beforeEach((to) => (to.name === 'game' ? { name: 'login' } : true))
    expect(await router.push('game', { id: '1' })).toBe('done')
    expect([router.route.name, history.location(), history.position()]).toEqual([
      'login',
      '/login',
      1,
    ])
  })

  it('caps redirect loops with an error', async () => {
    const { router } = await setup()
    router.beforeEach((to) =>
      to.name === 'login' ? { name: 'game', params: { id: '1' } } : { name: 'login' },
    )
    await expect(router.push('login')).rejects.toThrow(/Redirect loop/)
    expect(router.route.name).toBe('library')
  })

  it('rejects the navigation when the guard throws', async () => {
    const { router } = await setup()
    router.beforeEach(() => {
      throw new Error('boom')
    })
    await expect(router.push('login')).rejects.toThrow('boom')
  })

  it('takes one guard, and the stop function removes it', async () => {
    const { router } = await setup()
    const stop = router.beforeEach(() => false)
    expect(() => router.beforeEach(() => true)).toThrow(/one beforeEach/)
    stop()
    expect(await router.push('login')).toBe('done')
    router.beforeEach(() => true)
  })

  it('restores the history when a back step is cancelled', async () => {
    const { router, history } = await setup()
    await router.push('game', { id: '1' })
    await router.push('game', { id: '2' })
    const stop = router.beforeEach(() => false)
    router.back()
    await vi.waitFor(() => expect(history.position()).toBe(2))
    expect([router.route.path, history.location()]).toEqual(['/games/2', '/games/2'])
    stop()
    router.back() // The restore step itself did not navigate, and later steps still do.
    await vi.waitFor(() => expect(router.route.path).toBe('/games/1'))
  })

  it('replaces the entry when a back step is redirected', async () => {
    const { router, history } = await setup()
    await router.push('game', { id: '1' })
    await router.push('game', { id: '2' })
    router.beforeEach((to) =>
      to.name === 'game' && to.params.id === '1' ? { name: 'login' } : true,
    )
    router.back()
    await vi.waitFor(() => expect(router.route.name).toBe('login'))
    expect([history.location(), history.position()]).toEqual(['/login', 1])
  })

  it('drops a navigation overtaken while its guard is pending', async () => {
    const { router } = await setup()
    const slow = deferred<boolean>()
    router.beforeEach((to) => (to.name === 'game' ? slow.promise : true))
    const first = router.push('game', { id: '1' })
    expect(await router.push('login')).toBe('done')
    slow.resolve(true)
    expect(await first).toBe('superseded')
    expect(router.route.name).toBe('login')
  })

  it('drops an overtaken navigation even when its guard fails', async () => {
    const { router } = await setup()
    const slow = deferred<boolean>()
    router.beforeEach((to) => (to.name === 'game' ? slow.promise : true))
    const first = router.push('game', { id: '1' })
    await router.push('login')
    slow.reject(new Error('late'))
    expect(await first).toBe('superseded')
  })
})

type Loader = () => Promise<Component | { default: Component }>
function lazyRouter(loader: Loader) {
  const lazyRoutes = defineRoutes({
    library: { path: '/', component: Library },
    game: { path: '/games/:id', component: loader },
  })
  return createRouter({ routes: lazyRoutes, history: memoryHistory(), onError: () => {} })
}

describe('lazy components', () => {
  it('loads before committing, and loads once', async () => {
    const load = deferred<{ default: Component }>()
    const loader = vi.fn<Loader>(() => load.promise)
    const router = lazyRouter(loader)
    await router.start()
    const navigation = router.push('game', { id: '1' })
    await Promise.resolve()
    expect(router.route.name).toBe('library') // Not committed while the import is pending.
    load.resolve({ default: Game })
    expect(await navigation).toBe('done')
    expect(router.route.name).toBe('game')
    await router.push('library')
    await router.push('game', { id: '2' })
    expect(loader).toHaveBeenCalledTimes(1)
  })

  it('rejects the navigation when the import fails, and retries on the next one', async () => {
    const loader = vi
      .fn<Loader>()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(Game)
    const router = lazyRouter(loader)
    await router.start()
    await expect(router.push('game', { id: '1' })).rejects.toThrow('offline')
    expect(router.route.name).toBe('library')
    expect(await router.push('game', { id: '1' })).toBe('done')
    expect(loader).toHaveBeenCalledTimes(2)
  })

  it('drops a navigation overtaken while its import is pending', async () => {
    const load = deferred<Component>()
    const router = lazyRouter(() => load.promise)
    await router.start()
    const first = router.push('game', { id: '1' })
    await router.replace('library')
    load.resolve(Game)
    expect(await first).toBe('superseded')
    expect(router.route.name).toBe('library')
  })

  it('reports failures of navigations nobody awaits through onError', async () => {
    const onError = vi.fn<(error: unknown) => void>()
    const lazyRoutes = defineRoutes({
      game: { path: '/games/:id', component: () => Promise.reject(new Error('x')) },
    })
    const router = createRouter({ routes: lazyRoutes, history: memoryHistory('/games/1'), onError })
    router.install({ provide: () => {}, component: () => ({ component: () => {} }) } as never)
    await vi.waitFor(() => expect(onError).toHaveBeenCalledWith(new Error('x')))
  })
})
