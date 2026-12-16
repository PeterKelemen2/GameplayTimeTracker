import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h, nextTick, ref } from 'vue'
import { createNow, useCoarseNow } from './now'

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
  vi.setSystemTime(new Date('2026-12-15T12:00:00Z'))
})
afterEach(() => vi.useRealTimers())

describe('createNow', () => {
  it('sets no timer while no session runs', async () => {
    const running = ref(false)
    const clock = createNow(() => running.value)
    expect(vi.getTimerCount()).toBe(0)
    vi.advanceTimersByTime(10_000)
    expect(vi.getTimerCount()).toBe(0)
    clock.dispose()
  })

  it('ticks once per second while a session runs, and stops with the last one', async () => {
    const running = ref(false)
    const clock = createNow(() => running.value)
    const idle = clock.now.value

    running.value = true
    await nextTick()
    expect(vi.getTimerCount()).toBe(1)

    vi.advanceTimersByTime(1000)
    expect(clock.now.value).toBe(idle + 1000)
    vi.advanceTimersByTime(2000)
    expect(clock.now.value).toBe(idle + 3000)

    running.value = false
    await nextTick()
    expect(vi.getTimerCount()).toBe(0)
    const stopped = clock.now.value
    vi.advanceTimersByTime(5000)
    expect(clock.now.value).toBe(stopped)
    clock.dispose()
  })

  it('shows the real time at once when it starts after a long idle', async () => {
    const running = ref(false)
    const clock = createNow(() => running.value)
    vi.advanceTimersByTime(3_600_000)
    expect(clock.now.value).toBeLessThan(Date.now())

    running.value = true
    await nextTick()
    expect(clock.now.value).toBe(Date.now())
    clock.dispose()
  })

  it('does not start a second timer while it already runs', async () => {
    const count = ref(1)
    const clock = createNow(() => count.value > 0)
    count.value = 2
    await nextTick()
    expect(vi.getTimerCount()).toBe(1)
    clock.dispose()
  })

  it('clears its timer on dispose', () => {
    const clock = createNow(() => true)
    expect(vi.getTimerCount()).toBe(1)
    clock.dispose()
    expect(vi.getTimerCount()).toBe(0)
  })
})

describe('useCoarseNow', () => {
  const Probe = defineComponent({
    setup() {
      const now = useCoarseNow()
      return () => h('p', String(now.value))
    },
  })

  it('ticks once a minute while a component uses it, and shares one timer', async () => {
    const first = mount(Probe)
    const second = mount(Probe)
    expect(vi.getTimerCount()).toBe(1)
    const before = Date.now()
    vi.advanceTimersByTime(60_000)
    await nextTick()
    expect(Number(first.text())).toBe(before + 60_000)

    first.unmount()
    expect(vi.getTimerCount()).toBe(1)
    second.unmount()
    expect(vi.getTimerCount()).toBe(0)
  })
})
