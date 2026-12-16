<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import PencilIcon from '@gtt/ui/icons/pencil.svg?component'
import PlayIcon from '@gtt/ui/icons/play.svg?component'
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { useRouter } from '@gtt/ui/router'
import { computed, nextTick, ref, useId } from 'vue'
import { commands } from '../bindings'
import GameIcon from '../components/GameIcon.vue'
import RunningBadge from '../components/RunningBadge.vue'
import { formatDuration, formatRelative } from '../format'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { GameDetail } from '../models'
import type { routes } from '../routes'
import { useCoarseNow } from '../stores/now'
import { useGameClock } from '../stores/playtime'
import { describeError, invalidField } from './errors'
import MissingTargetDialog from './MissingTargetDialog.vue'
import { usePlay } from './usePlay'

const props = defineProps<{ game: GameDetail }>()
const emit = defineEmits<{ changed: [] }>()

const router = useRouter<typeof routes>()
const now = useCoarseNow()
const { running, elapsedSeconds, totalWithRunning } = useGameClock(
  () => props.game.id,
  () => props.game.total_seconds,
)
const lastPlayed = computed(() =>
  running.value ? 'now' : formatRelative(props.game.last_played_at, now.value),
)

// Play. The core asks any confirmation in a native dialog; the page only learns the outcome.
const playing = usePlay(() => props.game.id)
const playErrorId = useId()
const playButton = ref<HTMLButtonElement | null>(null)
/** The launch config whose program is missing, while the Locate… dialog is open. */
const missingConfigId = ref<string | null>(null)
const missingTarget = computed(
  () => props.game.launch_configs.find((c) => c.id === missingConfigId.value)?.target ?? null,
)

async function play(configId: string | null = null): Promise<void> {
  const result = await playing.play(configId)
  const failure = playing.state.failure
  if (result === 'failed' && failure?.code === 'launcher.target_missing') {
    // The details name the config that failed. Without them there is nothing to locate.
    missingConfigId.value = failure.detail('launch_config_id')
  }
}

/** Closes the Locate… dialog and puts the focus back on the Play button. */
async function closeMissing(): Promise<void> {
  missingConfigId.value = null
  await nextTick()
  playButton.value?.focus()
}

async function playLocated(configId: string): Promise<void> {
  missingConfigId.value = null
  await play(configId)
  await nextTick()
  if (missingConfigId.value === null) playButton.value?.focus()
}

// Rename
const nameId = useId()
const errorId = useId()
const editing = ref(false)
const draft = ref('')
const renameError = ref<IpcError | null>(null)
const busy = ref(false)
const nameInput = ref<HTMLInputElement | null>(null)
const renameButton = ref<HTMLButtonElement | null>(null)

async function startRename(): Promise<void> {
  draft.value = props.game.name
  renameError.value = null
  editing.value = true
  await nextTick()
  nameInput.value?.focus()
  nameInput.value?.select()
}

async function stopRename(): Promise<void> {
  editing.value = false
  await nextTick()
  renameButton.value?.focus()
}

async function saveRename(): Promise<void> {
  if (busy.value) return
  if (draft.value.trim() === props.game.name) return stopRename()
  busy.value = true
  renameError.value = null
  try {
    await unwrap(commands.gamesUpdate(props.game.id, { name: draft.value }))
    emit('changed')
    await stopRename()
  } catch (thrown) {
    renameError.value = toIpcError(thrown)
  } finally {
    busy.value = false
  }
}

// Delete, with a confirm step in the page.
const confirming = ref(false)
const deleteError = ref<IpcError | null>(null)
const cancelDelete = ref<HTMLButtonElement | null>(null)

async function askDelete(): Promise<void> {
  deleteError.value = null
  confirming.value = true
  await nextTick()
  cancelDelete.value?.focus() // The safe choice has the focus.
}

async function confirmDelete(): Promise<void> {
  if (busy.value) return
  busy.value = true
  deleteError.value = null
  try {
    await unwrap(commands.gamesDelete(props.game.id))
    await router.replace('library')
  } catch (thrown) {
    const error = toIpcError(thrown)
    if (error.code === 'game.not_found') await router.replace('library') // Already gone: same result.
    else deleteError.value = error
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <header class="header">
    <div class="header__title">
      <GameIcon class="header__icon" :name="game.name" :file="game.icon_file" />
      <template v-if="!editing">
        <h1>{{ game.name }}</h1>
        <button
          ref="renameButton"
          type="button"
          class="icon-btn"
          aria-label="Rename game"
          @click="startRename"
        >
          <PencilIcon class="icon" />
        </button>
      </template>
      <form v-else class="rename" @submit.prevent="saveRename" @keydown.esc="stopRename">
        <label class="visually-hidden" :for="nameId">Game name</label>
        <input
          :id="nameId"
          ref="nameInput"
          v-model="draft"
          class="input rename__input"
          autocomplete="off"
          :aria-invalid="invalidField(renameError) === 'name'"
          :aria-describedby="renameError ? errorId : undefined"
        />
        <button type="submit" class="btn btn--positive" :disabled="busy">
          <CheckIcon class="icon" />
          Save
        </button>
        <button type="button" class="btn btn--quiet" @click="stopRename">
          <XIcon class="icon" />
          Cancel
        </button>
      </form>
    </div>
    <p v-if="renameError" :id="errorId" class="alert" role="alert">
      {{ describeError(renameError, 'The game could not be renamed.') }}
    </p>

    <button
      ref="playButton"
      type="button"
      class="btn btn--positive"
      :disabled="playing.state.busy || running"
      :aria-describedby="playing.state.message ? playErrorId : undefined"
      @click="play()"
    >
      <PlayIcon class="icon" />
      {{ running ? 'Running' : 'Play' }}
    </button>
    <p v-if="playing.state.message" :id="playErrorId" class="alert" role="alert">
      {{ playing.state.message }}
    </p>
    <MissingTargetDialog
      v-if="missingConfigId !== null"
      :config-id="missingConfigId"
      :target="missingTarget"
      @close="closeMissing"
      @changed="emit('changed')"
      @located="playing.dismiss()"
      @play="playLocated"
    />

    <p class="header__stats">
      <span>Playtime: <strong>{{ formatDuration(totalWithRunning) }}</strong></span>
      <span>Last played: <strong>{{ lastPlayed }}</strong></span>
      <RunningBadge v-if="running" :seconds="elapsedSeconds" />
    </p>

    <div v-if="!confirming">
      <button type="button" class="btn btn--quiet" @click="askDelete">
        <TrashIcon class="icon" />
        Delete game
      </button>
    </div>
    <div v-else class="panel confirm" role="group" aria-label="Confirm deleting the game">
      <p>
        Delete “{{ game.name }}”? GTT stops tracking it and a running session ends. Its past
        sessions stay in your history.
      </p>
      <p v-if="deleteError" class="alert" role="alert">
        {{ describeError(deleteError, 'The game could not be deleted.') }}
      </p>
      <div class="form-actions">
        <button type="button" class="btn btn--negative" :disabled="busy" @click="confirmDelete">
          <TrashIcon class="icon" />
          Confirm delete
        </button>
        <button ref="cancelDelete" type="button" class="btn btn--quiet" @click="confirming = false">
          <XIcon class="icon" />
          Cancel
        </button>
      </div>
    </div>
  </header>
</template>

<style scoped>
.header {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 0.75rem;
}

.header__title {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  max-width: 100%;
}

.header__icon {
  width: 3.5rem;
  height: 3.5rem;
}

h1 {
  overflow-wrap: anywhere;
}

.header__stats {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 1.5rem;
}

.rename {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
}

.rename__input {
  min-width: 18rem;
  font-size: 1.25rem;
}

.confirm {
  max-width: 40rem;
}
</style>
