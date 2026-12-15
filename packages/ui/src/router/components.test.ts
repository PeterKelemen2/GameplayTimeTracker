import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import { defineComponent, h, type Component } from 'vue'
import { RouterLink, RouterView, useRoute, useRouter } from './components.ts'
import { memoryHistory } from './history.ts'
import { createRouter, defineRoutes } from './router.ts'

const view = (text: string) => defineComponent({ render: () => h('p', text) })
const GameView = defineComponent({
  setup() {
    const route = useRoute()
    return () => h('p', `game ${route.params.id}`)
  },
})
const routes = defineRoutes({
  library: { path: '/', component: view('library') },
  game: { path: '/games/:id', component: GameView },
  slow: { path: '/slow', component: () => slowView },
})
let slowView: Promise<Component>

async function mountApp(template: () => unknown, initial = '/') {
  const router = createRouter({ routes, history: memoryHistory(initial), onError: () => {} })
  const wrapper = mount(defineComponent({ render: template }), {
    global: { plugins: [router] },
    attachTo: document.body,
  })
  await flushPromises()
  return { router, wrapper }
}

describe('RouterView', () => {
  it('renders the current route and follows navigation', async () => {
    const { router, wrapper } = await mountApp(() => h(RouterView))
    expect(wrapper.text()).toBe('library')
    await router.push('game', { id: '3' })
    await flushPromises()
    expect(wrapper.text()).toBe('game 3')
    await router.push('game', { id: '4' }) // Same component, reactive params.
    await flushPromises()
    expect(wrapper.text()).toBe('game 4')
  })

  it('keeps the old view until a lazy component has loaded', async () => {
    let load!: (component: Component) => void
    slowView = new Promise((resolve) => (load = resolve))
    const { router, wrapper } = await mountApp(() => h(RouterView))
    const navigation = router.push('slow')
    await flushPromises()
    expect(wrapper.text()).toBe('library')
    load(view('slow'))
    await navigation
    await flushPromises()
    expect(wrapper.text()).toBe('slow')
  })

  it('renders nothing for a null route', async () => {
    const { wrapper } = await mountApp(() => h('main', h(RouterView)), '/nowhere')
    expect(wrapper.get('main').element.childElementCount).toBe(0)
  })
})

describe('useRoute and useRouter', () => {
  it('give a readonly reactive route and the router', async () => {
    let seen: ReturnType<typeof useRoute> | undefined
    let router: ReturnType<typeof useRouter> | undefined
    const Probe = defineComponent({
      setup() {
        seen = useRoute()
        router = useRouter()
        return () => h('span', seen?.path)
      },
    })
    const app = await mountApp(() => h(Probe))
    expect(router).toBe(app.router)
    await app.router.push('game', { id: '9' })
    await flushPromises()
    expect(app.wrapper.text()).toBe('/games/9')
    ;(seen as { path: string }).path = '/hacked'
    expect(seen?.path).toBe('/games/9')
  })

  it('throw without an installed router', () => {
    const Lost = defineComponent({ setup: () => (useRoute(), () => null) })
    expect(() => mount(Lost)).toThrow(/No router installed/)
  })
})

async function linkApp(props: Record<string, unknown>) {
  const app = await mountApp(() => h(RouterLink as Component, props, () => 'Game 1'))
  return { ...app, link: app.wrapper.get('a') }
}

describe('RouterLink', () => {
  it('renders a real link with aria-current when active', async () => {
    const { router, link } = await linkApp({ to: 'game', params: { id: 'a b' }, class: 'x' })
    expect(link.attributes()).toEqual({ href: '/games/a%20b', class: 'x' })
    expect(link.text()).toBe('Game 1')
    await router.push('game', { id: 'a b' })
    await flushPromises()
    expect(link.attributes('aria-current')).toBe('page')
  })

  it('navigates on a plain left click', async () => {
    const { router, link } = await linkApp({ to: 'game', params: { id: '1' } })
    await link.trigger('click')
    await flushPromises()
    expect(router.route.path).toBe('/games/1')
    expect(link.attributes('aria-current')).toBe('page')
  })

  it('replaces the entry with the replace prop', async () => {
    const history = memoryHistory()
    const router = createRouter({ routes, history })
    const wrapper = mount(() => h(RouterLink, { to: 'game', params: { id: '1' }, replace: true }), {
      global: { plugins: [router] },
    })
    await wrapper.get('a').trigger('click')
    await flushPromises()
    expect([history.location(), history.position()]).toEqual(['/games/1', 0])
  })

  it('leaves modified, middle, target and prevented clicks to the browser', async () => {
    // Records whether the link prevented the default, then stops jsdom from following the link.
    const preventedByLink: boolean[] = []
    const stopNavigation = (event: Event) => {
      preventedByLink.push(event.defaultPrevented)
      event.preventDefault()
    }
    document.addEventListener('click', stopNavigation)
    const { router, link } = await linkApp({ to: 'game', params: { id: '1' } })
    for (const init of [
      { ctrlKey: true },
      { metaKey: true },
      { shiftKey: true },
      { altKey: true },
    ]) {
      await link.trigger('click', init)
    }
    await link.trigger('click', { button: 1 })
    const blank = await linkApp({ to: 'game', params: { id: '1' }, target: '_blank' })
    await blank.link.trigger('click')
    await flushPromises()
    expect([router.route.name, blank.router.route.name]).toEqual(['library', 'library'])
    expect(preventedByLink).toEqual([false, false, false, false, false, false])

    const prevented = new MouseEvent('click', { bubbles: true, cancelable: true })
    prevented.preventDefault()
    link.element.dispatchEvent(prevented)
    await flushPromises()
    expect(router.route.name).toBe('library')
    document.removeEventListener('click', stopNavigation)
  })
})
