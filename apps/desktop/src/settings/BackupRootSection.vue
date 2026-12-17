<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { commands, events } from '../bindings'
import BackupProgress from '../backups/BackupProgress.vue'
import { describeBackupError, describeRootError } from '../backups/errors'
import { useBackupProgress } from '../backups/useBackupProgress'
import { toIpcError, unwrap } from '../ipc'
import type { BackupsRootInfo } from '../models'
import { listenAll } from '../stores/events'

// Save backups (frontend.md § Settings page, desktop.md § The backups root, ADR 0030): where the snapshots of all games
// are stored, and **Change folder…**. The folder picker and the confirmation are native dialogs from Rust, and the
// page sends no path (ADR 0014). The core copies every backup to the new folder before it uses it, and
// `backup-progress` with the operation `move` shows the copy. `null` (the user closed the picker) and `declined`
// show nothing. A folder that fails a check, or a copy that fails, shows as an alert: the old folder stays in use.

type Result = { kind: 'moved'; leftBehind: number } | { kind: 'failed'; message: string }

const root = shallowRef<BackupsRootInfo | null>(null)
const loading = ref(true)
const loadError = ref<string | null>(null)
const busy = ref(false)
const result = shallowRef<Result | null>(null)
const button = ref<HTMLButtonElement | null>(null)
// A move and a garbage collection have no game, so their progress is the one with no game.
const progress = useBackupProgress(() => null)

let stop: (() => void) | null = null
let unmounted = false

async function load(): Promise<void> {
  loadError.value = null
  try {
    root.value = await unwrap(commands.backupsRootGet())
  } catch (thrown) {
    loadError.value = describeBackupError(
      toIpcError(thrown),
      'The backups folder could not be loaded.',
    )
  } finally {
    loading.value = false
  }
}

onMounted(async () => {
  const unlisten = await listenAll([events.coreResync.listen(() => void load())])
  if (unmounted) unlisten()
  else stop = unlisten
  await load()
})
onBeforeUnmount(() => {
  unmounted = true
  stop?.()
})

async function change(): Promise<void> {
  if (busy.value) return
  busy.value = true
  result.value = null
  try {
    const outcome = await unwrap(commands.backupsRootChangeViaPicker())
    if (outcome?.outcome === 'moved') {
      root.value = outcome.root
      result.value = { kind: 'moved', leftBehind: outcome.left_behind }
    }
  } catch (thrown) {
    result.value = { kind: 'failed', message: describeRootError(toIpcError(thrown)) }
    // The root may be different from what the page shows (for example, its drive came back).
    await load()
  } finally {
    busy.value = false
    progress.end('move')
  }
  // The button was disabled and lost the focus.
  await nextTick()
  button.value?.focus()
}
</script>

<template>
  <section class="panel" aria-labelledby="settings-backups">
    <h2 id="settings-backups">Save backups</h2>
    <p class="muted">
      GTT keeps the snapshots of the save files of all your games in one folder. Database backups
      are another thing: they stay next to the database, and a new folder here does not move them.
    </p>

    <p v-if="loading" class="muted">Loading the backups folder…</p>
    <p v-else-if="loadError" class="alert" role="alert">
      {{ loadError }}
      <button type="button" class="btn btn--quiet" @click="load">Try again</button>
    </p>
    <template v-else-if="root">
      <p class="folder">
        <span class="muted">Backups folder: </span><code>{{ root.path }}</code>
        <span class="tag">{{ root.is_default ? 'Default folder' : 'Chosen folder' }}</span>
      </p>
      <p v-if="!root.available" class="alert" role="alert">
        This folder is not available. Connect its drive. Until then, backups and restores fail.
      </p>
    </template>

    <div class="form-actions">
      <button ref="button" type="button" class="btn" :disabled="busy || loading" @click="change">
        Change folder…
      </button>
    </div>
    <p class="muted">
      A system dialog asks you to confirm. GTT then copies every backup to the new folder, and uses
      it when the copy is complete. You need free space for a second copy for a while. The old files
      are deleted after the copy.
    </p>

    <BackupProgress
      v-if="busy && progress.running.move !== undefined"
      label="Moving the backups"
      :progress="progress.running.move"
    />
    <p v-if="result?.kind === 'moved'" class="notice" role="status">
      The save backups are now in the new folder.
      <template v-if="result.leftBehind > 0">
        {{ result.leftBehind }} {{ result.leftBehind === 1 ? 'file' : 'files' }} in the old folder
        could not be deleted. GTT does not use {{ result.leftBehind === 1 ? 'it' : 'them' }}
        any more.
      </template>
    </p>
    <p v-else-if="result?.kind === 'failed'" class="alert" role="alert">{{ result.message }}</p>
  </section>
</template>

<style scoped>
.folder {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
  overflow-wrap: anywhere;
}
</style>
