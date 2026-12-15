// <RouterView>, <RouterLink>, useRouter() and useRoute().
import { defineComponent, h, inject } from 'vue'
import type { Component, InjectionKey, PropType, VNode } from 'vue'
import type { ParamsField, Route, RouteName, Router, RouteTable } from './router.ts'

type Context = { router: Router; componentOf(name: string | null): Component | undefined }
export const ROUTER: InjectionKey<Context> = Symbol('router')

function context(): Context {
  const ctx = inject(ROUTER, null)
  if (!ctx) throw new Error('No router installed: call app.use(router) first')
  return ctx
}

/** The router. Pass the route table type for typed calls: `useRouter<typeof routes>()`. */
export const useRouter = <R extends RouteTable = RouteTable>() =>
  context().router as unknown as Router<R>

/** The current route: readonly and reactive. */
export const useRoute = <R extends RouteTable = RouteTable>() => context().router.route as Route<R>

/** Renders the current route's component. A route change that keeps the component reuses it. */
export const RouterView = defineComponent({
  name: 'RouterView',
  setup() {
    const { router, componentOf } = context()
    return () => {
      const component = componentOf(router.route.name)
      return component ? h(component) : null
    }
  },
})

type Untyped<T> = (name: string, params?: Record<string, string>) => T

/** A real `<a href>`. Plain left clicks navigate in place; modified, middle and `target` clicks do not. */
export const RouterLink = defineComponent({
  name: 'RouterLink',
  props: {
    to: { type: String, required: true },
    params: { type: Object as PropType<Record<string, string>>, default: undefined },
    replace: Boolean,
  },
  setup(props, { attrs, slots }) {
    const { router } = context()
    function onClick(event: MouseEvent): void {
      if (event.button || event.defaultPrevented || (attrs.target ?? '_self') !== '_self') return
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
      event.preventDefault()
      const navigate = (props.replace ? router.replace : router.push) as Untyped<Promise<unknown>>
      navigate(props.to, props.params).catch(router.onError)
    }
    return () => {
      const target = (router.resolve as Untyped<Route>)(props.to, props.params)
      const current = target.path === router.route.path ? 'page' : undefined
      const href = (router.href as Untyped<string>)(props.to, props.params)
      return h('a', { href, 'aria-current': current, onClick }, slots.default?.())
    }
  },
})

/**
 * RouterLink typed for one route table, for template type checks. Register it in each app:
 * `declare module 'vue' { interface GlobalComponents { RouterLink: TypedRouterLink<typeof routes> } }`
 */
export type TypedRouterLink<R extends RouteTable> = <N extends RouteName<R>>(
  props: { to: N; replace?: boolean } & ParamsField<R, N>,
) => VNode
