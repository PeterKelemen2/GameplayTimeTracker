// The router core: typed route table, navigation with one async guard, lazy components.
// Navigation is by route name only, never by raw URL, so there is no open-redirect surface.
import { readonly, shallowReactive, type App, type Component } from 'vue'
import { ROUTER, RouterLink, RouterView } from './components.ts'
import type { RouterHistory } from './history.ts'
import { build, compile, match } from './match.ts'

type Lazy = () => Promise<Component | { default: Component }>
/** Any function is taken as a lazy loader, so write functional components as objects. */
export type RouteDef = { readonly path: string; readonly component: Component | Lazy }
export type RouteTable = Record<string, RouteDef>
export type RouteName<R extends RouteTable> = keyof R & string

type ParamNames<P> = P extends `${string}:${infer Rest}`
  ? Rest extends `${infer Name}/${infer Tail}`
    ? Name | ParamNames<Tail>
    : Rest
  : never
/** `'/games/:id'` gives `{ id: string }`; a plain `string` path gives `Record<string, string>`. */
export type PathParams<P extends string> = string extends P
  ? Record<string, string>
  : { [K in ParamNames<P>]: string }
export type RouteParams<R extends RouteTable, N extends RouteName<R>> = PathParams<R[N]['path']>
type ParamKeys<R extends RouteTable, N extends RouteName<R>> = keyof RouteParams<R, N>
/** What follows a route name in push/replace/href: nothing, or exactly that route's params. */
export type ParamArgs<R extends RouteTable, N extends RouteName<R>> =
  ParamKeys<R, N> extends never ? [] : [params: RouteParams<R, N>]
export type ParamsField<R extends RouteTable, N extends RouteName<R>> =
  ParamArgs<R, N> extends [] ? { params?: undefined } : { params: RouteParams<R, N> }

/** The current route. `name` is `null` before the first navigation, and for unknown paths when
 * there is no `notFound` route. */
export type Route<R extends RouteTable = RouteTable> = Readonly<
  | { [N in RouteName<R>]: { name: N; params: RouteParams<R, N>; path: string } }[RouteName<R>]
  | { name: null; params: Record<string, never>; path: string }
>
export type RouteTarget<R extends RouteTable> = {
  [N in RouteName<R>]: { name: N } & ParamsField<R, N>
}[RouteName<R>]
/** `true` continues, `false` cancels, a target redirects. */
export type Guard<R extends RouteTable> = (
  to: Route<R>,
  from: Route<R>,
) => boolean | RouteTarget<R> | Promise<boolean | RouteTarget<R>>
/** `superseded`: a newer navigation started before this one committed. Errors reject instead. */
export type NavigationResult = 'done' | 'cancelled' | 'superseded'

export interface RouterOptions<R extends RouteTable> {
  routes: R
  history: RouterHistory
  /** Route shown for unknown paths; the URL keeps the unknown path. It must take no params. */
  notFound?: { [N in RouteName<R>]: ParamArgs<R, N> extends [] ? N : never }[RouteName<R>]
  /** Gets the errors of navigations nobody awaits: links, back/forward, the first navigation. */
  onError?: (error: unknown) => void
}

export interface Router<R extends RouteTable = RouteTable> {
  /** Readonly and reactive. */
  readonly route: Route<R>
  push<N extends RouteName<R>>(name: N, ...params: ParamArgs<R, N>): Promise<NavigationResult>
  replace<N extends RouteName<R>>(name: N, ...params: ParamArgs<R, N>): Promise<NavigationResult>
  back(): void
  forward(): void
  resolve<N extends RouteName<R>>(name: N, ...params: ParamArgs<R, N>): Route<R>
  href<N extends RouteName<R>>(name: N, ...params: ParamArgs<R, N>): string
  /** Sets the one guard; returns a function that removes it. */
  beforeEach(guard: Guard<R>): () => void
  /** Listens to the history and navigates to its current location, once. `app.use(router)` calls it. */
  start(): Promise<NavigationResult>
  onError: (error: unknown) => void
  install(app: App): void
}

type AnyRoute = { name: string | null; params: Readonly<Record<string, string>>; path: string }
type Kind = 'push' | 'replace' | 'pop'
const MAX_REDIRECTS = 10

export const defineRoutes = <const R extends RouteTable>(routes: R): R => routes

export function createRouter<R extends RouteTable>(options: RouterOptions<R>): Router<R> {
  const { routes, history, notFound } = options
  const compiled = compile(routes)
  const loaded = new Map<string | null, Component>()
  const state = shallowReactive<AnyRoute>({ name: null, params: {}, path: '' })
  let guard: Guard<R> | undefined
  let navId = 0
  let committedPos = history.position()
  let restoring = false
  let started: Promise<NavigationResult> | undefined

  function resolve(name: string, params?: unknown): AnyRoute {
    const route = compiled.find((r) => r.name === name)
    if (!route) throw new Error(`Unknown route "${name}"`)
    return { name, ...build(route, params as Record<string, string> | undefined) }
  }
  function fromPath(path: string): AnyRoute {
    const found = match(compiled, path)
    try {
      if (found) return resolve(found.name, found.params)
    } catch {} // A param that cannot round-trip (`.` or `..`) makes the path unknown.
    return { name: notFound ?? null, params: {}, path }
  }

  async function navigate(target: AnyRoute, kind: Kind): Promise<NavigationResult> {
    const id = ++navId
    const from = { ...state } as Route<R>
    let to = target
    try {
      for (let hops = 0; ; hops++) {
        const verdict = guard ? await guard(to as Route<R>, from) : true
        if (id !== navId) return 'superseded'
        if (verdict === true) break
        if (verdict === false) return restore(kind, 'cancelled')
        if (hops === MAX_REDIRECTS) throw new Error(`Redirect loop navigating to ${target.path}`)
        to = resolve(verdict.name, verdict.params)
      }
      const def = to.name === null ? undefined : routes[to.name]?.component
      if (def && !loaded.has(to.name)) {
        const mod = typeof def === 'function' ? await (def as Lazy)() : def
        loaded.set(to.name, 'default' in mod ? mod.default : mod) // Cached: imports run once.
      }
      if (id !== navId) return 'superseded'
    } catch (error) {
      if (id !== navId) return 'superseded'
      throw restore(kind, error)
    }
    if (kind === 'push' && to.path !== state.path) history.push(to.path)
    else if (kind !== 'pop' || to !== target) history.replace(to.path) // A pop writes only redirects.
    committedPos = history.position()
    Object.assign(state, to)
    return 'done'
  }
  // After a cancelled or failed back/forward step, step back to the committed entry.
  function restore<T>(kind: Kind, result: T): T {
    if (kind === 'pop' && history.position() !== committedPos) {
      restoring = true
      history.go(committedPos - history.position())
    }
    return result
  }
  const report = (navigation: Promise<unknown>) => void navigation.catch(router.onError)
  history.listen(() => {
    if (restoring) restoring = false
    else report(navigate(fromPath(history.location()), 'pop'))
  })

  const router: Router<R> = {
    route: readonly(state) as Route<R>,
    push: async (name, ...params) => navigate(resolve(name, params[0]), 'push'),
    replace: async (name, ...params) => navigate(resolve(name, params[0]), 'replace'),
    back: () => history.go(-1),
    forward: () => history.go(1),
    resolve: (name, ...params) => resolve(name, params[0]) as Route<R>,
    href: (name, ...params) => history.createHref(resolve(name, params[0]).path),
    beforeEach(next) {
      if (guard) throw new Error('Only one beforeEach guard is supported')
      guard = next
      return () => void (guard === next && (guard = undefined))
    },
    start: () => (started ??= navigate(fromPath(history.location()), 'pop')),
    onError: options.onError ?? ((error) => console.error(error)),
    install(app) {
      app.provide(ROUTER, {
        router: router as unknown as Router,
        componentOf: (n) => loaded.get(n),
      })
      app.component('RouterView', RouterView).component('RouterLink', RouterLink)
      report(router.start())
    },
  }
  return router
}
