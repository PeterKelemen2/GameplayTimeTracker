<script setup lang="ts">
// The sessions of a game (desktop.md § Manual sessions, ADR 0025): the form that adds a manual session, and the
// list, newest first, with the running one on top. An ended session can be deleted after a confirmation in the
// page. The list loads again on the events that change it (`useSessions`).
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { computed, nextTick, ref } from 'vue'
import { commands } from '../bindings'
import RunningBadge from '../components/RunningBadge.vue'
import { formatDuration } from '../format'
import { toIpcError, unwrap } from '../ipc'
import type { Session } from '../models'
import { useNow } from '../stores'
import { describeError } from './errors'
import { isoText, localDateTimeFormatter } from './localTime'
import SessionForm from './SessionForm.vue'
import { useSessions } from './useSessions'

const props = defineProps<{ gameId: string }>()

const SOURCE_LABELS: Record<string, string> = {
  tracked: 'Tracked',
  manual: 'Manual',
  imported: 'Imported',
}

const list = useSessions(() => props.gameId)
const now = useNow()

const rows = computed(() => {
  const format = localDateTimeFormatter()
  return list.state.sessions.map((session: Session) => {
    const ended = session.ended_at !== null
    return {
      id: session.id,
      running: !ended,
      source: SOURCE_LABELS[session.source] ?? session.source,
      start: format(session.started_at),
      startIso: isoText(session.started_at),
      end: session.ended_at === null ? null : format(session.ended_at),
      endIso: session.ended_at === null ? null : isoText(session.ended_at),
      startedAt: session.started_at,
      /** The length of an ended session. A running one counts up with the shared clock. */
      lengthS: session.ended_at === null ? 0 : (session.ended_at - session.started_at) / 1000,
    }
  })
})
type Row = (typeof rows.value)[number]

const elapsed = (row: Row): number => Math.max(0, Math.floor((now.value - row.startedAt) / 1000))

const heading = ref<HTMLElement | null>(null)
const listElement = ref<HTMLElement | null>(null)

// Delete, with a confirmation in the page. One confirmation is open at a time.
const confirmingId = ref<string | null>(null)
const deleting = ref(false)
const actionError = ref<string | null>(null)
let cancelButton: HTMLButtonElement | null = null
const setCancelButton = (element: unknown): void => {
  cancelButton = element instanceof HTMLButtonElement ? element : null
}

/** The Delete button of a session, which is the way back to where the user was. */
function deleteButtonOf(id: string): HTMLElement | null {
  for (const item of listElement.value?.querySelectorAll('li[data-session-id]') ?? []) {
    if (item instanceof HTMLElement && item.dataset.sessionId === id) {
      return item.querySelector('button.icon-btn')
    }
  }
  return null
}

/** Puts the focus back on the Delete button of the session, or on the heading when that session is gone. */
async function restoreFocus(id: string): Promise<void> {
  await nextTick()
  const target = deleteButtonOf(id) ?? heading.value
  target?.focus()
}

async function askDelete(row: Row): Promise<void> {
  actionError.value = null
  confirmingId.value = row.id
  await nextTick()
  cancelButton?.focus() // The safe choice has the focus.
}

async function cancelDelete(): Promise<void> {
  const id = confirmingId.value
  confirmingId.value = null
  if (id !== null) await restoreFocus(id)
}

async function confirmDelete(row: Row): Promise<void> {
  if (deleting.value) return
  deleting.value = true
  actionError.value = null
  try {
    await unwrap(commands.sessionsDelete(row.id))
    confirmingId.value = null
    await list.reload()
  } catch (thrown) {
    const error = toIpcError(thrown)
    actionError.value = describeError(error, 'The session could not be deleted.')
    confirmingId.value = null
    // The list was out of date: the session is gone, or it is running now.
    if (error.code === 'session.not_found' || error.code === 'session.running') await list.reload()
  } finally {
    deleting.value = false
  }
  await restoreFocus(row.id)
}
</script>

<template>
  <section class="panel" aria-labelledby="sessions-title">
    <h2 id="sessions-title" ref="heading" tabindex="-1">Sessions</h2>
    <p>
      The playtime of a game is the total of its sessions, plus any time imported from Gameplay Time
      Tracker 2. Add time that you played while GTT was not running, or delete a session that is
      wrong. Times are in your local time zone.
    </p>

    <h3 class="part-title">Add a session</h3>
    <SessionForm :game-id="gameId" @added="list.reload" />

    <h3 class="part-title">History</h3>
    <p v-if="list.state.status === 'loading'" class="muted">Loading the sessions…</p>
    <p v-else-if="list.state.status === 'error'" class="alert" role="alert">
      {{ describeError(list.state.error!, 'The sessions could not be loaded.') }}
      <button type="button" class="btn btn--quiet" @click="list.reload">Try again</button>
    </p>
    <p v-else-if="rows.length === 0" class="notice">This game has no sessions yet.</p>
    <ul v-else ref="listElement" class="rows">
      <li v-for="row in rows" :key="row.id" class="row" :data-session-id="row.id">
        <div class="row__main">
          <span class="session__head">
            <RunningBadge v-if="row.running" :seconds="elapsed(row)" />
            <strong v-else>{{ formatDuration(row.lengthS) }}</strong>
            <span class="tag">{{ row.source }}</span>
          </span>
          <span>
            <span class="muted">Start: </span>
            <time :datetime="row.startIso ?? undefined">{{ row.start }}</time>
          </span>
          <span>
            <span class="muted">End: </span>
            <time v-if="row.end !== null" :datetime="row.endIso ?? undefined">{{ row.end }}</time>
            <template v-else>Still running</template>
          </span>

          <div
            v-if="confirmingId === row.id"
            class="panel"
            role="group"
            :aria-label="`Confirm deleting the session from ${row.start}`"
            @keydown.esc="cancelDelete"
          >
            <p>
              Delete this session? Its time leaves the playtime of this game. You cannot undo this.
            </p>
            <div class="form-actions">
              <button
                type="button"
                class="btn btn--negative"
                :disabled="deleting"
                @click="confirmDelete(row)"
              >
                <TrashIcon class="icon" />
                Confirm delete
              </button>
              <button
                :ref="setCancelButton"
                type="button"
                class="btn btn--quiet"
                :disabled="deleting"
                @click="cancelDelete"
              >
                <XIcon class="icon" />
                Cancel
              </button>
            </div>
          </div>
        </div>
        <button
          v-if="!row.running"
          type="button"
          class="icon-btn"
          :aria-label="`Delete session from ${row.start}`"
          :disabled="confirmingId === row.id"
          @click="askDelete(row)"
        >
          <TrashIcon class="icon" />
        </button>
      </li>
    </ul>
    <p v-if="actionError" class="alert" role="alert">{{ actionError }}</p>

    <template v-if="list.state.status === 'ready' && list.state.hasMore">
      <p v-if="list.state.moreError" class="alert" role="alert">
        {{ describeError(list.state.moreError, 'Older sessions could not be loaded.') }}
      </p>
      <div class="form-actions">
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="list.state.loadingMore"
          @click="list.loadMore"
        >
          Show older
        </button>
      </div>
    </template>
  </section>
</template>

<style scoped>
.part-title {
  font-size: 1.125rem;
}

.session__head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
</style>
