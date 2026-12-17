<script setup lang="ts">
// The save backups of a game (frontend.md § Game page, desktop.md § Local save backups, ADR 0028 to ADR 0030): the save
// folder, the settings, **Back up now** and the list of snapshots. The save folder comes from a native folder picker
// that Rust opens, so the page never sends a path (ADR 0014). Restore and delete ask in a native dialog from Rust.
// The page loads again on `backups-changed` for this game, and it shows `backup-progress` of this game.
import { nextTick, ref } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import BackupNow from './BackupNow.vue'
import BackupSettingsForm from './BackupSettingsForm.vue'
import { describeBackupError } from './errors'
import SnapshotList from './SnapshotList.vue'
import { useBackups } from './useBackups'
import { describeError } from '../game/errors'

const props = defineProps<{ gameId: string }>()

const backups = useBackups(() => props.gameId)

const heading = ref<HTMLElement | null>(null)
const chooseButton = ref<HTMLButtonElement | null>(null)
const changeButton = ref<HTMLButtonElement | null>(null)
const folderError = ref<string | null>(null)

/** The picker button that is on the page now gets the focus: the one that was used may have gone or turned disabled. */
async function focusPicker(): Promise<void> {
  await nextTick()
  ;(changeButton.value ?? chooseButton.value)?.focus()
}

/** **Choose folder…** and **Change folder…**: the same command. `null` is a cancelled picker and shows nothing. */
async function pickFolder(): Promise<void> {
  if (backups.busy) return
  folderError.value = null
  try {
    const config = await backups.track(() =>
      unwrap(commands.backupsConfigSetSavePathViaPicker(props.gameId)),
    )
    if (config !== null) backups.setConfig(config)
  } catch (thrown) {
    folderError.value = describeBackupError(toIpcError(thrown), 'The save folder could not be set.')
  }
  await focusPicker()
}

/** **Stop backing up**: deletes the config. The snapshots stay. */
async function stopBackingUp(): Promise<void> {
  if (backups.busy) return
  folderError.value = null
  try {
    await backups.track(() => unwrap(commands.backupsConfigClear(props.gameId)))
    backups.setConfig(null)
    await backups.reload()
  } catch (thrown) {
    folderError.value = describeError(toIpcError(thrown), 'The save backups could not be stopped.')
  }
  await focusPicker()
}

/** A snapshot was deleted and its row is gone: the section heading is the nearest fixed place. */
function focusHeading(): void {
  void nextTick(() => heading.value?.focus())
}
</script>

<template>
  <section class="panel" aria-labelledby="backups-title">
    <h2 id="backups-title" ref="heading" tabindex="-1">Save backups</h2>

    <p v-if="backups.state.status === 'loading'" class="muted">Loading the save backups…</p>
    <p v-else-if="backups.state.status === 'error'" class="alert" role="alert">
      {{ describeBackupError(backups.state.error!, 'The save backups could not be loaded.') }}
      <button type="button" class="btn btn--quiet" @click="backups.reload">Try again</button>
    </p>

    <template v-else-if="backups.state.config === null">
      <p>
        Back up the save files of this game. Choose the folder that holds them, and GTT copies its
        files into snapshots that you can restore later. A system dialog opens for the folder.
      </p>
      <div class="form-actions">
        <button
          ref="chooseButton"
          type="button"
          class="btn"
          :disabled="backups.busy"
          @click="pickFolder"
        >
          Choose folder…
        </button>
      </div>
      <p v-if="folderError" class="alert" role="alert">{{ folderError }}</p>
      <template v-if="backups.state.snapshots.length > 0">
        <h3 class="part-title">Snapshots</h3>
        <SnapshotList
          :snapshots="backups.state.snapshots"
          :can-restore="false"
          :backups="backups"
          @deleted="focusHeading"
        />
      </template>
    </template>

    <template v-else>
      <h3 class="part-title">Save folder</h3>
      <p class="folder">
        <code>{{ backups.state.config.save_path }}</code>
      </p>
      <div class="form-actions">
        <button
          ref="changeButton"
          type="button"
          class="btn btn--quiet"
          :disabled="backups.busy"
          @click="pickFolder"
        >
          Change folder…
        </button>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="backups.busy"
          @click="stopBackingUp"
        >
          Stop backing up
        </button>
      </div>
      <p class="muted">
        Stop backing up removes the save folder and the settings below from this game. Its snapshots
        stay.
      </p>
      <p v-if="folderError" class="alert" role="alert">{{ folderError }}</p>

      <h3 class="part-title">Settings</h3>
      <BackupSettingsForm :game-id="gameId" :config="backups.state.config" :backups="backups" />

      <h3 class="part-title">Snapshots</h3>
      <BackupNow :game-id="gameId" :backups="backups" />
      <SnapshotList
        :snapshots="backups.state.snapshots"
        :can-restore="true"
        :backups="backups"
        @deleted="focusHeading"
      />
    </template>
  </section>
</template>

<style scoped>
.part-title {
  font-size: 1.125rem;
}

.folder {
  overflow-wrap: anywhere;
}
</style>
