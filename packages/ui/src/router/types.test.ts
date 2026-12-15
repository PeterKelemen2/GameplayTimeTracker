// Type tests: vue-tsc (`pnpm --filter @gtt/ui typecheck`) checks the `@ts-expect-error` lines; vitest
// runs the file so that the expectTypeOf calls also count as tests.
import { describe, expectTypeOf, it } from 'vitest'
import { defineComponent } from 'vue'
import type { TypedRouterLink } from './components.ts'
import { memoryHistory } from './history.ts'
import { createRouter, defineRoutes, type PathParams, type Route, type Router } from './router.ts'

const View = defineComponent({})
const routes = defineRoutes({
  library: { path: '/', component: View },
  game: { path: '/games/:id', component: async () => ({ default: View }) },
  gameTab: { path: '/games/:id/:tab', component: View },
})
type Routes = typeof routes

describe('types', () => {
  it('derives params from the path', () => {
    expectTypeOf<PathParams<'/'>>().toEqualTypeOf<{}>()
    expectTypeOf<PathParams<'/games/:id'>>().toEqualTypeOf<{ id: string }>()
    expectTypeOf<PathParams<'/a/:x/b/:y'>>().toEqualTypeOf<{ x: string; y: string }>()
    expectTypeOf<PathParams<string>>().toEqualTypeOf<Record<string, string>>()
  })

  it('checks names and params at call sites', () => {
    const router = createRouter({ routes, history: memoryHistory(), notFound: 'library' })
    // Type-only: the calls are never made.
    const calls = () => {
      void router.push('library')
      void router.push('game', { id: '1' })
      void router.replace('gameTab', { id: '1', tab: 'stats' })
      // @ts-expect-error library takes no params
      void router.push('library', {})
      // @ts-expect-error missing params
      void router.push('game')
      // @ts-expect-error missing param
      void router.push('gameTab', { id: '1' })
      // @ts-expect-error extra param
      void router.push('game', { id: '1', tab: 'x' })
      // @ts-expect-error wrong param type
      void router.push('game', { id: 1 })
      // @ts-expect-error unknown route
      void router.push('settings')
    }
    expectTypeOf(calls).toBeFunction()
    expectTypeOf(router).toEqualTypeOf<Router<Routes>>()
  })

  it('only accepts param-less routes as notFound', () => {
    expectTypeOf(createRouter<Routes>)
      .parameter(0)
      .toHaveProperty('notFound')
    // @ts-expect-error game needs params
    createRouter({ routes, history: memoryHistory(), notFound: 'game' })
  })

  it('narrows the route by name', () => {
    const route = {} as Route<Routes>
    if (route.name === 'gameTab')
      expectTypeOf(route.params).toEqualTypeOf<{ tab: string; id: string }>()
    if (route.name === null) expectTypeOf(route.params).toEqualTypeOf<Record<string, never>>()
    expectTypeOf(route.name).toEqualTypeOf<'library' | 'game' | 'gameTab' | null>()
  })

  it('types guard redirects', () => {
    const router = createRouter({ routes, history: memoryHistory() })
    const calls = () => {
      router.beforeEach(() => ({ name: 'game', params: { id: '1' } }))
      router.beforeEach(async () => ({ name: 'library' }))
      // @ts-expect-error missing params in a redirect
      router.beforeEach(() => ({ name: 'game' }))
      // @ts-expect-error unknown route in a redirect
      router.beforeEach(() => ({ name: 'settings' }))
    }
    expectTypeOf(calls).toBeFunction()
  })

  it('types RouterLink props through TypedRouterLink', () => {
    type Link = TypedRouterLink<Routes>
    const link = {} as Link
    const calls = () => {
      link({ to: 'library' })
      link({ to: 'game', params: { id: '1' }, replace: true })
      // @ts-expect-error missing params
      link({ to: 'game' })
      // @ts-expect-error wrong params
      link({ to: 'gameTab', params: { id: '1' } })
      // @ts-expect-error unknown route
      link({ to: 'settings' })
    }
    expectTypeOf(calls).toBeFunction()
  })
})
