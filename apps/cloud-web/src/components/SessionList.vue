<script setup lang="ts">
// The user's active web sessions (`GET /api/v1/me/sessions`), with Revoke. The session of this browser is marked,
// and revoking it logs the user out.
import { useRouter } from '@gtt/ui/router'
import { computed, nextTick, onMounted, ref } from 'vue'
import type { SessionInfo } from '../api/bindings'
import { isApiError } from '../api/client'
import { listSessions, revokeSession } from '../api/endpoints'
import { formatDateTime } from '../format'
import { describeError } from '../messages'
import { clearPending } from '../oauth'
import type { routes } from '../routes'
import { clearSession } from '../stores/session'
import StatusMessage from './StatusMessage.vue'

const router = useRouter<typeof routes>()
const sessions = ref<SessionInfo[] | null>(null)
const error = ref<string | null>(null)
const status = ref<string | null>(null)
const busyId = ref<string | null>(null)
const heading = ref<HTMLElement | null>(null)

/** This browser's session first, then the newest. */
const sorted = computed(() =>
  (sessions.value ?? []).toSorted(
    (a, b) => Number(b.current) - Number(a.current) || b.created_at.localeCompare(a.created_at),
  ),
)

async function load(): Promise<void> {
  try {
    sessions.value = await listSessions()
    error.value = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
  }
}

async function revoke(session: SessionInfo): Promise<void> {
  if (busyId.value !== null) return
  busyId.value = session.id
  error.value = status.value = null
  try {
    await revokeSession(session.id)
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    // `not_found`: the session is gone already, which is what the user wanted. The list shows the truth.
    if (thrown.code !== 'not_found') error.value = describeError(thrown)
    await load()
    busyId.value = null
    return
  }
  busyId.value = null
  if (session.current) {
    clearSession()
    clearPending()
    await router.replace('login')
    return
  }
  await load()
  status.value = 'The session was revoked.'
  // The Revoke button is gone, so the focus moves to the heading of the list.
  await nextTick()
  heading.value?.focus()
}

onMounted(load)
defineExpose({ reload: load })
</script>

<template>
  <section class="panel" aria-labelledby="sessions-title">
    <h2 id="sessions-title" ref="heading" tabindex="-1">Active sessions</h2>
    <p class="muted">
      Each browser that is signed in to your account. Revoke a session you do not know or no longer
      use.
    </p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <StatusMessage :message="status" />
    <p v-if="sessions === null && !error" class="muted">Loading…</p>
    <ul v-if="sessions" class="rows">
      <li v-for="session in sorted" :key="session.id" class="row">
        <div class="row__main">
          <span class="session__agent">
            {{ session.user_agent || 'Unknown browser' }}
            <span v-if="session.current" class="tag">This session</span>
          </span>
          <span class="muted">
            Signed in {{ formatDateTime(session.created_at) }}
            <template v-if="session.last_used_at">
              · Last used {{ formatDateTime(session.last_used_at) }}
            </template>
            <template v-if="session.last_ip"> · {{ session.last_ip }}</template>
          </span>
          <span class="muted">Expires {{ formatDateTime(session.expires_at) }}</span>
        </div>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="busyId !== null"
          :aria-label="`Revoke the session from ${formatDateTime(session.created_at)}${session.current ? ' (this session)' : ''}`"
          @click="revoke(session)"
        >
          Revoke
        </button>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.session__agent {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
  overflow-wrap: anywhere;
}
</style>
