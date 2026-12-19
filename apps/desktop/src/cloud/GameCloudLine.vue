<script setup lang="ts">
import { onScopeDispose, ref } from 'vue'
import { commands, events } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { listenAll } from '../stores/events'
import IdentifyDialog from './IdentifyDialog.vue'
import { useCloudStatus } from './useCloudStatus'

// The "Cloud" line of the game page, only while an account exists (frontend.md § Game page). `cloud_game_mapping`
// gives the mapped user game's ID; the desktop does not store its name, so the line looks it up in
// `cloud_user_games` (a call to the server) and says only "identified" when that fails. A game without a mapping is
// "not identified" when `cloud_games_unidentified` lists it, else it waits for the server to resolve it.
const props = defineProps<{ gameId: string; gameName: string }>()

type State =
  | { kind: 'mapped'; name: string | null }
  | { kind: 'unidentified' }
  | { kind: 'waiting' }

const cloud = useCloudStatus()
const state = ref<State | null>(null)
const open = ref(false)
const error = ref<string | null>(null)
const button = ref<HTMLButtonElement | null>(null)
let loads = 0
// The name of the last looked-up user game (`null` when the lookup failed): `cloud-sync-changed` comes often, and
// the server is asked again only when the mapping changes or the page opens again.
let known: { id: string; name: string | null } | null = null

async function mappedName(userGameId: string): Promise<string | null> {
  if (known?.id === userGameId) return known.name
  try {
    const games = await unwrap(commands.cloudUserGames())
    known = { id: userGameId, name: games.find((g) => g.id === userGameId)?.display_name ?? null }
  } catch {
    // Offline, or not connected: the line still says that the game is identified.
    known = { id: userGameId, name: null }
  }
  return known.name
}

async function load(): Promise<void> {
  if (cloud.state.status === null) return
  const mine = ++loads
  try {
    const mapping = await unwrap(commands.cloudGameMapping(props.gameId))
    let next: State
    if (mapping) {
      next = { kind: 'mapped', name: await mappedName(mapping.user_game_id) }
    } else {
      const list = await unwrap(commands.cloudGamesUnidentified())
      next = list.some((g) => g.game_id === props.gameId)
        ? { kind: 'unidentified' }
        : { kind: 'waiting' }
    }
    if (mine !== loads) return
    state.value = next
    error.value = null
  } catch (thrown) {
    if (mine !== loads) return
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
    <template v-else-if="state !== null">
      <span v-if="state.kind === 'mapped' && state.name !== null">
        Cloud: identified as <strong>{{ state.name }}</strong>
      </span>
      <span v-else-if="state.kind === 'mapped'">Cloud: identified (synced with the server)</span>
      <span v-else-if="state.kind === 'waiting'">Cloud: waiting for the server to identify it</span>
      <span v-else>Cloud: not identified</span>
      <button ref="button" type="button" class="btn btn--quiet" @click="open = true">
        {{ state.kind === 'mapped' ? 'Change…' : 'Identify…' }}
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
