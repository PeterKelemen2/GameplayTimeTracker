<script setup lang="ts">
import { onScopeDispose, ref } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { listenAll } from '../stores/events'
import IdentifyDialog from './IdentifyDialog.vue'
import { useCloudStatus } from './useCloudStatus'

// The "Cloud" line of the game page, only while an account exists (frontend.md § Game page). No command returns one
// game's mapping, so the line uses `cloud_games_unidentified`: a game in that list is "not identified", and any
// other game has a mapping.
const props = defineProps<{ gameId: string; gameName: string }>()

const cloud = useCloudStatus()
const identified = ref<boolean | null>(null)
const open = ref(false)
const error = ref<string | null>(null)
const button = ref<HTMLButtonElement | null>(null)

async function load(): Promise<void> {
  if (cloud.state.status === null) return
  try {
    const list = await unwrap(commands.cloudGamesUnidentified())
    identified.value = !list.some((g) => g.game_id === props.gameId)
    error.value = null
  } catch (thrown) {
    error.value = toIpcError(thrown).message
  }
}

async function refresh(): Promise<void> {
  await cloud.reload()
  await load()
}

function close(): void {
  open.value = false
  setTimeout(() => button.value?.focus(), 0)
}

let stop: (() => void) | undefined
let disposed = false
void (async () => {
  const unlisten = await listenAll([events.cloudSyncChanged.listen(() => void load())])
  if (disposed) unlisten()
  else stop = unlisten
  await cloud.reload()
  await load()
})()
onScopeDispose(() => {
  disposed = true
  stop?.()
})
</script>

<template>
  <section v-if="cloud.state.status" class="cloud-line" aria-label="Cloud">
    <p v-if="error" class="muted">Cloud: the identification could not be read.</p>
    <template v-else-if="identified !== null">
      <span>
        Cloud:
        {{ identified ? 'identified (synced with the server)' : 'not identified' }}
      </span>
      <button ref="button" type="button" class="btn btn--quiet" @click="open = true">
        {{ identified ? 'Change…' : 'Identify…' }}
      </button>
    </template>
    <IdentifyDialog
      v-if="open"
      :game-id="gameId"
      :game-name="gameName"
      @close="close"
      @changed="refresh"
    />
  </section>
</template>

<style scoped>
.cloud-line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.75rem;
}
.cloud-line p {
  margin: 0;
}
</style>
