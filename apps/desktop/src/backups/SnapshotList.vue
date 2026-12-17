<script setup lang="ts">
// A game's snapshots, newest first (`backups_snapshots_list`, ADR 0028): the time in the user's zone, what made the
// snapshot, how many files and how big, the note, and how many files were skipped. Each snapshot has **Files**
// (the list of its files, in pages), **Restore…** (the dialog that explains the restore) and **Delete…** (Rust asks
// in a native dialog, because a script in the page could otherwise delete every backup). The page shows the dialogs'
// outcome only: `declined` shows nothing.
import { computed, nextTick, ref } from 'vue'
import { commands } from '../bindings'
import { formatBytes } from '../format'
import { isoText, localDateTimeFormatter } from '../game/localTime'
import { toIpcError, unwrap } from '../ipc'
import type { Snapshot } from '../models'
import { describeBackupError, isStale } from './errors'
import RestoreDialog from './RestoreDialog.vue'
import SnapshotFiles from './SnapshotFiles.vue'
import type { BackupsModel } from './useBackups'
import { countWord, triggerWord } from './words'

const props = defineProps<{
  snapshots: Snapshot[]
  /** Whether the game has a save folder. A restore needs one (`backups.no_config`). */
  canRestore: boolean
  backups: BackupsModel
}>()
const emit = defineEmits<{
  /** A snapshot was deleted, and its row is gone: the parent decides where the focus goes. */
  deleted: []
}>()

const rows = computed(() => {
  const format = localDateTimeFormatter()
  return props.snapshots.map((snapshot) => ({
    snapshot,
    time: format(snapshot.created_at),
    iso: isoText(snapshot.created_at),
    trigger: triggerWord(snapshot.trigger),
    files: countWord(snapshot.file_count, 'file'),
    size: formatBytes(snapshot.total_size),
  }))
})
type Row = (typeof rows.value)[number]

const list = ref<HTMLElement | null>(null)
/** The snapshots whose file list is open. */
const opened = ref(new Set<string>())
const restoring = ref<Snapshot | null>(null)
const error = ref<string | null>(null)
const deleted = ref<string | null>(null)

function toggleFiles(id: string): void {
  const next = new Set(opened.value)
  if (!next.delete(id)) next.add(id)
  opened.value = next
}

/** A button of a snapshot's row, to give the focus back to. */
function buttonOf(id: string, action: 'restore' | 'delete'): HTMLElement | null {
  for (const item of list.value?.querySelectorAll('li[data-snapshot-id]') ?? []) {
    if (item instanceof HTMLElement && item.dataset.snapshotId === id) {
      return item.querySelector(`button[data-action="${action}"]`)
    }
  }
  return null
}

function openRestore(row: Row): void {
  error.value = null
  deleted.value = null
  restoring.value = row.snapshot
}

async function closeRestore(): Promise<void> {
  const id = restoring.value?.id
  restoring.value = null
  await nextTick()
  if (id !== undefined) buttonOf(id, 'restore')?.focus()
}

async function remove(row: Row): Promise<void> {
  if (props.backups.busy) return
  error.value = null
  deleted.value = null
  const id = row.snapshot.id
  try {
    // Rust asks in a native dialog. `declined` (Cancel, or another dialog is open) shows nothing.
    const outcome = await props.backups.track(() => unwrap(commands.backupsSnapshotDelete(id)))
    if (outcome === 'deleted') {
      deleted.value = `The snapshot from ${row.time} was deleted.`
      await props.backups.reload()
      emit('deleted')
      return
    }
  } catch (thrown) {
    const failure = toIpcError(thrown)
    error.value = describeBackupError(failure, 'The snapshot could not be deleted.')
    if (isStale(failure)) await props.backups.reload()
  }
  // The button was disabled while the command ran, and lost the focus.
  await nextTick()
  buttonOf(id, 'delete')?.focus()
}
</script>

<template>
  <div class="snapshots">
    <p v-if="rows.length === 0" class="notice">
      No snapshots yet. Back up now to make the first one.
    </p>
    <ul v-else ref="list" class="rows">
      <li
        v-for="row in rows"
        :key="row.snapshot.id"
        class="row snapshot"
        :data-snapshot-id="row.snapshot.id"
      >
        <div class="row__main">
          <span class="snapshot__head">
            <time :datetime="row.iso ?? undefined"><strong>{{ row.time }}</strong></time>
            <span class="tag">{{ row.trigger }}</span>
          </span>
          <span>
            {{ row.files }}, {{ row.size
            }}<template v-if="row.snapshot.skipped_count > 0"
              >, {{ countWord(row.snapshot.skipped_count, 'file') }} skipped</template
            >
          </span>
          <span v-if="row.snapshot.note">
            <span class="muted">Note: </span>{{ row.snapshot.note }}
          </span>
        </div>
        <div class="snapshot__actions">
          <button
            type="button"
            class="btn btn--quiet"
            :aria-expanded="opened.has(row.snapshot.id)"
            @click="toggleFiles(row.snapshot.id)"
          >
            Files<span class="visually-hidden"> of the snapshot from {{ row.time }}</span>
          </button>
          <button
            v-if="canRestore"
            type="button"
            class="btn btn--quiet"
            data-action="restore"
            :disabled="backups.busy"
            @click="openRestore(row)"
          >
            Restore…<span class="visually-hidden"> the snapshot from {{ row.time }}</span>
          </button>
          <button
            type="button"
            class="btn btn--quiet"
            data-action="delete"
            :disabled="backups.busy"
            @click="remove(row)"
          >
            Delete…<span class="visually-hidden"> the snapshot from {{ row.time }}</span>
          </button>
        </div>
        <SnapshotFiles
          v-if="opened.has(row.snapshot.id)"
          class="snapshot__files"
          :snapshot-id="row.snapshot.id"
          :label="row.time"
          @stale="backups.reload"
        />
      </li>
    </ul>
    <p v-if="rows.length > 0 && !canRestore" class="muted">
      This game has no save folder now. Choose one again to restore these snapshots.
    </p>
    <div role="status">
      <p v-if="deleted" class="notice">{{ deleted }}</p>
    </div>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>

    <RestoreDialog
      v-if="restoring"
      :key="restoring.id"
      :snapshot="restoring"
      :backups="backups"
      @close="closeRestore"
    />
  </div>
</template>

<style scoped>
.snapshots {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.snapshot {
  flex-wrap: wrap;
  align-items: flex-start;
}

.snapshot__head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.snapshot__files {
  flex: 1 1 100%;
}

.snapshot__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
}
</style>
