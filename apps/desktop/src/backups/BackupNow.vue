<script setup lang="ts">
// **Back up now** (`backups_snapshot_create`, ADR 0028): a manual snapshot with an optional note. The progress comes
// from `backup-progress`. When it ends, the page says how many files were backed up and lists the first files that
// the walk skipped, each with its reason. The save folder may be in use by the game, so a note says that a backup
// while the game runs can mix two moments.
import { nextTick, ref, useId } from 'vue'
import { commands } from '../bindings'
import { formatBytes } from '../format'
import { toIpcError, unwrap } from '../ipc'
import type { SnapshotSkippedFile } from '../models'
import BackupProgress from './BackupProgress.vue'
import { describeBackupError, isStale } from './errors'
import type { BackupsModel } from './useBackups'
import { countWord, skipReasonWord } from './words'

const props = defineProps<{ gameId: string; backups: BackupsModel }>()

/** The longest note (`backups_snapshot_create`). */
const NOTE_MAX = 200

const ids = { note: useId(), hint: useId() }
const note = ref('')
const creating = ref(false)
const error = ref<string | null>(null)
const result = ref<{
  files: number
  bytes: number
  skippedCount: number
  skipped: SnapshotSkippedFile[]
} | null>(null)
const button = ref<HTMLButtonElement | null>(null)

async function create(): Promise<void> {
  if (creating.value || props.backups.busy) return
  creating.value = true
  error.value = null
  result.value = null
  try {
    const text = note.value.trim()
    const made = await props.backups.track(() =>
      unwrap(commands.backupsSnapshotCreate(props.gameId, text === '' ? null : text)),
    )
    result.value = {
      files: made.snapshot.file_count,
      bytes: made.snapshot.total_size,
      skippedCount: made.snapshot.skipped_count,
      skipped: made.skipped,
    }
    note.value = ''
    await props.backups.reload()
  } catch (thrown) {
    const failure = toIpcError(thrown)
    error.value = describeBackupError(failure, 'The backup could not be made.')
    if (isStale(failure)) await props.backups.reload()
  } finally {
    creating.value = false
    props.backups.progress.end('snapshot')
  }
  // The button was disabled and lost the focus.
  await nextTick()
  button.value?.focus()
}
</script>

<template>
  <div class="now">
    <form class="form" novalidate @submit.prevent="create">
      <div class="field">
        <label class="field__label" :for="ids.note">Note (optional)</label>
        <input
          :id="ids.note"
          v-model="note"
          type="text"
          class="input"
          :maxlength="NOTE_MAX"
          autocomplete="off"
          :disabled="creating"
          :aria-describedby="ids.hint"
        />
        <p :id="ids.hint" class="field__hint">
          Up to {{ NOTE_MAX }} characters. You can back up while the game runs, but a file that the
          game writes meanwhile can come from another moment than the files beside it.
        </p>
      </div>
      <div class="form-actions">
        <button ref="button" type="submit" class="btn" :disabled="creating || backups.busy">
          Back up now
        </button>
      </div>
    </form>

    <BackupProgress
      v-if="creating || backups.progress.running.snapshot !== undefined"
      label="Backing up"
      :progress="backups.progress.running.snapshot ?? null"
    />
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <div role="status">
      <p v-if="result" class="notice">
        Backup made: {{ countWord(result.files, 'file') }}, {{ formatBytes(result.bytes) }}.
        <template v-if="result.skippedCount > 0">
          {{ countWord(result.skippedCount, 'file') }} skipped.
        </template>
      </p>
    </div>
    <details v-if="result && result.skipped.length > 0">
      <summary>Skipped files</summary>
      <ul class="skipped__list">
        <li v-for="file in result.skipped" :key="file.relative_path">
          <code>{{ file.relative_path }}</code>
          <span class="muted"> – {{ skipReasonWord(file.reason) }}</span>
        </li>
      </ul>
      <p v-if="result.skippedCount > result.skipped.length" class="muted">
        and {{ result.skippedCount - result.skipped.length }} more
      </p>
    </details>
  </div>
</template>

<style scoped>
.now {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.skipped__list {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin: 0.5rem 0;
  padding: 0 0 0 1.25rem;
}
</style>
