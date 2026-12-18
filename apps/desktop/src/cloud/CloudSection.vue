<script setup lang="ts">
import { onMounted, onScopeDispose, ref } from 'vue'
import {
  commands,
  events,
  type CloudRejection_Serialize as Rejection,
  type UnidentifiedGame,
} from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { listenAll } from '../stores/events'
import BackfillPrompt from './BackfillPrompt.vue'
import CloudAccount from './CloudAccount.vue'
import ConnectForm from './ConnectForm.vue'
import { describeCloudError } from './errors'
import IdentifyDialog from './IdentifyDialog.vue'
import { useCloudStatus } from './useCloudStatus'

// Settings → Cloud (frontend.md § Cloud section, ADR 0044, ADR 0047). It talks to the core only through the
// `cloud_*` commands and reloads on `cloud-sync-changed`.
const cloud = useCloudStatus()
const unidentified = ref<UnidentifiedGame[]>([])
const rejections = ref<Rejection[]>([])
const listError = ref<string | null>(null)
const identifying = ref<UnidentifiedGame | null>(null)
const identifyButtons = new Map<string, HTMLButtonElement>()

async function loadLists(): Promise<void> {
  if (cloud.state.status === null) {
    unidentified.value = []
    rejections.value = []
    return
  }
  try {
    const [games, rows] = await Promise.all([
      unwrap(commands.cloudGamesUnidentified()),
      unwrap(commands.cloudRejections()),
    ])
    unidentified.value = games
    rejections.value = rows
    listError.value = null
  } catch (thrown) {
    listError.value = describeCloudError(toIpcError(thrown), 'The lists could not be loaded.')
  }
}

async function changed(): Promise<void> {
  await cloud.reload()
  await loadLists()
}

function closeIdentify(): void {
  const game = identifying.value
  identifying.value = null
  if (game) setTimeout(() => identifyButtons.get(game.game_id)?.focus(), 0)
}

let stop: (() => void) | undefined
let disposed = false
onMounted(async () => {
  const unlisten = await listenAll([
    events.cloudSyncChanged.listen(() => void loadLists()),
    events.gamesChanged.listen(() => void loadLists()),
  ])
  if (disposed) unlisten()
  else stop = unlisten
  await cloud.reload()
  await loadLists()
})
onScopeDispose(() => {
  disposed = true
  stop?.()
})

const when = (ms: number): string => new Date(ms).toLocaleString()
</script>

<template>
  <section class="panel cloud" aria-labelledby="settings-cloud">
    <h2 id="settings-cloud">Cloud</h2>

    <p v-if="cloud.state.error && !cloud.state.loaded" class="alert" role="alert">
      The cloud account could not be read. {{ cloud.state.error.message }}
    </p>
    <p v-else-if="!cloud.state.loaded" class="muted">Loading the cloud account…</p>

    <template v-else-if="cloud.state.status === null">
      <p class="muted">
        Connect to a GTT server to sync your sessions, so you can see your stats in a browser and
        share them with friends. The server shows its own page where you approve this computer.
      </p>
      <ConnectForm label="Connect" @done="changed" />
    </template>

    <template v-else>
      <BackfillPrompt
        v-if="cloud.state.status.backfill_choice === null && cloud.state.status.status === 'active'"
        @answered="changed"
      />
      <CloudAccount :status="cloud.state.status" @changed="changed" />

      <p v-if="listError" class="alert" role="alert">{{ listError }}</p>

      <div class="part" role="group" aria-labelledby="cloud-unidentified">
        <h3 id="cloud-unidentified">Games that need identifying</h3>
        <p v-if="unidentified.length === 0" class="muted">Every game is identified.</p>
        <ul v-else class="rows">
          <li v-for="game in unidentified" :key="game.game_id" class="row">
            <span class="row__main">{{ game.name }}</span>
            <button
              :ref="(el) => el && identifyButtons.set(game.game_id, el as HTMLButtonElement)"
              type="button"
              class="btn btn--quiet"
              :aria-label="`Identify… ${game.name}`"
              @click="identifying = game"
            >
              Identify…
            </button>
          </li>
        </ul>
      </div>

      <div class="part" role="group" aria-labelledby="cloud-details">
        <h3 id="cloud-details">Sync details</h3>
        <p v-if="rejections.length === 0" class="muted">The server refused nothing.</p>
        <ul v-else class="rows">
          <li v-for="(r, index) in rejections" :key="index" class="row">
            <div class="row__main">
              <strong>{{ r.kind }}</strong> <code>{{ r.entity_id }}</code>
              <p><code>{{ r.code }}</code><template v-if="r.message"> {{ r.message }}</template></p>
            </div>
            <span class="muted">{{ when(r.rejected_at) }}</span>
          </li>
        </ul>
      </div>
    </template>

    <IdentifyDialog
      v-if="identifying"
      :game-id="identifying.game_id"
      :game-name="identifying.name"
      @close="closeIdentify"
      @changed="changed"
    />
  </section>
</template>

<style scoped>
.part {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.cloud p,
.cloud h3 {
  margin: 0;
}
</style>
