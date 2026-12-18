<script setup lang="ts">
import { onMounted, onScopeDispose, ref } from 'vue'
import { commands, events, type DeletedGame_Serialize as DeletedGame } from '../bindings'
import { formatDuration } from '../format'
import { toIpcError, unwrap } from '../ipc'
import { listenAll } from '../stores/events'

// Deleted games (ADR 0050, frontend.md § Deleted games). Restore brings the game back; Purge… asks in a native
// dialog from Rust, so the page adds no confirmation of its own.
const games = ref<DeletedGame[]>([])
const loaded = ref(false)
const busy = ref(false)
const error = ref<string | null>(null)
const notice = ref<string | null>(null)

async function load(): Promise<void> {
  try {
    games.value = await unwrap(commands.gamesListDeleted())
    loaded.value = true
  } catch (thrown) {
    error.value = `The deleted games could not be loaded. ${toIpcError(thrown).message}`
  }
}

async function act(action: () => Promise<string | null>, failure: string): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  notice.value = null
  try {
    notice.value = await action()
  } catch (thrown) {
    const failed = toIpcError(thrown)
    error.value =
      failed.code === 'game.conflict'
        ? `The game cannot be restored. ${failed.message}`
        : failed.code === 'game.not_found' || failed.code === 'game.not_deleted'
          ? 'That game changed in the meantime. The list was reloaded.'
          : `${failure} ${failed.message}`
  } finally {
    busy.value = false
    await load()
  }
}

const restore = (game: DeletedGame): Promise<void> =>
  act(async () => {
    await unwrap(commands.gamesRestore(game.id))
    return `Restored “${game.name}”. It is in your library again. Its process matchers may need to be added again before GTT tracks it.`
  }, 'The game could not be restored.')

const purge = (game: DeletedGame): Promise<void> =>
  act(async () => {
    const outcome = await unwrap(commands.gamesPurgeViaDialog(game.id))
    return outcome === 'purged' ? `Purged “${game.name}”.` : null
  }, 'The game could not be purged.')

let stop: (() => void) | undefined
let disposed = false
onMounted(async () => {
  const unlisten = await listenAll([
    events.gamesChanged.listen(() => void load()),
    events.coreResync.listen(() => void load()),
  ])
  if (disposed) unlisten()
  else stop = unlisten
  await load()
})
onScopeDispose(() => {
  disposed = true
  stop?.()
})
</script>

<template>
  <div class="part" role="group" aria-labelledby="settings-deleted">
    <h3 id="settings-deleted">Deleted games</h3>
    <p class="muted">
      A deleted game keeps its sessions and save snapshots. Restore it to use it again, or purge it
      to delete everything of it for good.
    </p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="loaded && games.length === 0" class="muted">No deleted games.</p>
    <ul v-else-if="games.length > 0" class="rows">
      <li v-for="game in games" :key="game.id" class="row">
        <div class="row__main">
          <strong>{{ game.name }}</strong>
          <p class="muted">
            {{ game.session_count }} {{ game.session_count === 1 ? 'session' : 'sessions' }},
            {{ formatDuration(game.total_seconds) }}, {{ game.snapshot_count }}
            {{ game.snapshot_count === 1 ? 'snapshot' : 'snapshots' }}
          </p>
        </div>
        <button
          type="button"
          class="btn"
          :disabled="busy"
          :aria-label="`Restore ${game.name}`"
          @click="restore(game)"
        >
          Restore
        </button>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="busy"
          :aria-label="`Purge… ${game.name}`"
          @click="purge(game)"
        >
          Purge…
        </button>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.part {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.part p {
  margin: 0;
}
</style>
