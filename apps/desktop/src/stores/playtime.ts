import { computed, toValue, type MaybeRefOrGetter } from 'vue'
import { useActiveSessions, useNow } from './index'

/**
 * The time of one game as the UI shows it. A game's total is the core's `total_seconds` plus the elapsed time of
 * its running session, which the core does not count until the session ends (desktop.md § Live clock).
 */
export function useGameClock(
  gameId: MaybeRefOrGetter<string>,
  totalSeconds: MaybeRefOrGetter<number>,
) {
  const sessions = useActiveSessions()
  const now = useNow()
  const startedAt = computed(() => sessions.startedAt(toValue(gameId)))
  const running = computed(() => startedAt.value !== undefined)
  const elapsedSeconds = computed(() =>
    startedAt.value === undefined
      ? 0
      : Math.max(0, Math.floor((now.value - startedAt.value) / 1000)),
  )
  const totalWithRunning = computed(() => toValue(totalSeconds) + elapsedSeconds.value)
  return { running, elapsedSeconds, totalWithRunning }
}
