// The paged session list of the web UI: the first page, then "Load more" with the `next_before` of the last page.
// A change of the game filter starts over. An answer that arrives after a restart is dropped.
import { computed, onMounted, ref, watch, type ComputedRef, type Ref } from 'vue'
import type { Device, SessionListItem } from '../api/bindings'
import { isApiError } from '../api/client'
import { listDevices, listSessionPage } from '../api/endpoints'
import { describeError } from '../messages'

export interface SessionFeed {
  sessions: Ref<SessionListItem[]>
  /** `true` until the first page has come. */
  loading: Ref<boolean>
  loadingMore: Ref<boolean>
  hasMore: Ref<boolean>
  /** The error code of the failed request, for pages that branch on it (`not_found`, for one). */
  errorCode: Ref<string | null>
  error: Ref<string | null>
  deviceNames: ComputedRef<Map<string, string>>
  loadMore: () => Promise<void>
}

/** `userGameId` is the filter, `null` for all sessions. */
export function useSessionFeed(userGameId: () => string | null): SessionFeed {
  const sessions = ref<SessionListItem[]>([])
  const loading = ref(true)
  const loadingMore = ref(false)
  const nextBefore = ref<string | null>(null)
  const error = ref<string | null>(null)
  const errorCode = ref<string | null>(null)
  const devices = ref<Device[]>([])
  let generation = 0

  const fail = (thrown: unknown): void => {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
    errorCode.value = thrown.code
  }

  async function loadFirst(): Promise<void> {
    const mine = ++generation
    sessions.value = []
    nextBefore.value = null
    error.value = errorCode.value = null
    loading.value = true
    loadingMore.value = false
    try {
      const page = await listSessionPage({ userGameId: userGameId() })
      if (mine !== generation) return
      sessions.value = page.sessions
      nextBefore.value = page.next_before ?? null
    } catch (thrown) {
      if (mine === generation) fail(thrown)
    }
    if (mine === generation) loading.value = false
  }

  async function loadMore(): Promise<void> {
    if (nextBefore.value === null || loadingMore.value) return
    const mine = generation
    loadingMore.value = true
    error.value = errorCode.value = null
    try {
      const page = await listSessionPage({ userGameId: userGameId(), before: nextBefore.value })
      if (mine !== generation) return
      sessions.value = [...sessions.value, ...page.sessions]
      nextBefore.value = page.next_before ?? null
    } catch (thrown) {
      if (mine === generation) fail(thrown)
    }
    if (mine === generation) loadingMore.value = false
  }

  async function loadDevices(): Promise<void> {
    try {
      devices.value = await listDevices()
    } catch (thrown) {
      // Without the names a row says "Unknown device"; the sessions are still worth showing.
      if (!isApiError(thrown)) throw thrown
    }
  }

  onMounted(() => {
    void loadFirst()
    void loadDevices()
  })
  watch(userGameId, () => void loadFirst())

  return {
    sessions,
    loading,
    loadingMore,
    hasMore: computed(() => nextBefore.value !== null),
    errorCode,
    error,
    deviceNames: computed(() => new Map(devices.value.map((d) => [d.id, d.name]))),
    loadMore,
  }
}
