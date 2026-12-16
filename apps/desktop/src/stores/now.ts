// Clocks that components share.
//
// `useNow()` is the live clock. It ticks once per second, and only while a session runs: with nothing running
// the app stays idle, and the window can sit in the tray without waking up. `useCoarseNow()` is a slow clock
// for relative dates such as "3 minutes ago", which must not go stale on a window that stays open.
import { effectScope, onScopeDispose, readonly, ref, watch, getCurrentScope, type Ref } from 'vue'

const TICK_MS = 1000
const COARSE_TICK_MS = 60_000

/** A clock (Unix epoch milliseconds) that ticks while `isRunning()` is true. Call `dispose` to stop it. */
export function createNow(isRunning: () => boolean) {
  const now = ref(Date.now())
  let timer: ReturnType<typeof setInterval> | undefined
  const scope = effectScope(true)

  function stopTimer(): void {
    if (timer !== undefined) clearInterval(timer)
    timer = undefined
  }

  scope.run(() => {
    watch(
      isRunning,
      (running) => {
        stopTimer()
        if (!running) return
        now.value = Date.now() // The clock has been idle: do not show a time from before.
        timer = setInterval(() => (now.value = Date.now()), TICK_MS)
      },
      { immediate: true, flush: 'sync' },
    )
  })

  return {
    now: readonly(now) as Readonly<Ref<number>>,
    dispose(): void {
      scope.stop()
      stopTimer()
    },
  }
}

export type NowClock = ReturnType<typeof createNow>

const coarse = ref(Date.now())
let coarseUsers = 0
let coarseTimer: ReturnType<typeof setInterval> | undefined

/** A clock that ticks once a minute while a component that calls this is mounted. */
export function useCoarseNow(): Readonly<Ref<number>> {
  if (coarseUsers++ === 0) {
    coarse.value = Date.now()
    coarseTimer = setInterval(() => (coarse.value = Date.now()), COARSE_TICK_MS)
  }
  if (getCurrentScope()) {
    onScopeDispose(() => {
      if (--coarseUsers === 0) clearInterval(coarseTimer)
    })
  }
  return readonly(coarse) as Readonly<Ref<number>>
}
