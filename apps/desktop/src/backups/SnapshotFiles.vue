<script setup lang="ts">
// The files of one snapshot (`backups_snapshot_files`): 500 in a page, in the order of their paths. **Show more** asks
// for the page after the last path that is shown (`after`). A path comes from a file name on disk, so it is shown as
// text only.
import { onMounted, reactive } from 'vue'
import { commands } from '../bindings'
import { formatBytes } from '../format'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { SnapshotFile } from '../models'
import { describeBackupError, isStale } from './errors'

const props = defineProps<{ snapshotId: string; label: string }>()
const emit = defineEmits<{ stale: [] }>()

/** How many files `backups_snapshot_files` returns at most. A full page may have another one behind it. */
const PAGE_SIZE = 500

const state = reactive({
  files: [] as SnapshotFile[],
  loading: true,
  hasMore: false,
  error: null as string | null,
})

let running = false

async function load(): Promise<void> {
  if (running) return
  running = true
  state.loading = true
  state.error = null
  try {
    const after = state.files[state.files.length - 1]?.relative_path ?? null
    const page = await unwrap(commands.backupsSnapshotFiles(props.snapshotId, after))
    state.files.push(...page)
    state.hasMore = page.length >= PAGE_SIZE
  } catch (thrown) {
    const failure: IpcError = toIpcError(thrown)
    state.error = describeBackupError(failure, 'The files could not be loaded.')
    if (isStale(failure)) emit('stale')
  } finally {
    state.loading = false
    running = false
  }
}

onMounted(load)
</script>

<template>
  <div class="files">
    <p v-if="state.error" class="alert" role="alert">
      {{ state.error }}
      <button type="button" class="btn btn--quiet" :disabled="state.loading" @click="load">
        Try again
      </button>
    </p>
    <p v-if="state.loading && state.files.length === 0" class="muted">Loading the files…</p>
    <p v-else-if="!state.error && state.files.length === 0" class="muted">
      This snapshot has no files.
    </p>
    <div
      v-if="state.files.length > 0"
      class="files__scroll"
      role="region"
      tabindex="0"
      :aria-label="`Files of the snapshot from ${label}`"
    >
      <ul class="files__list">
        <li v-for="file in state.files" :key="file.relative_path" class="files__row">
          <code>{{ file.relative_path }}</code>
          <span class="muted">{{ formatBytes(file.size) }}</span>
        </li>
      </ul>
    </div>
    <div v-if="state.hasMore" class="form-actions">
      <button type="button" class="btn btn--quiet" :disabled="state.loading" @click="load">
        Show more
      </button>
    </div>
  </div>
</template>

<style scoped>
.files {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}

.files__scroll {
  max-height: 18rem;
  padding: 0.5rem;
  overflow-y: auto;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
}

.files__list {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.files__row {
  display: flex;
  justify-content: space-between;
  gap: 1rem;
}

.files__row code {
  padding: 0;
  background: none;
}
</style>
