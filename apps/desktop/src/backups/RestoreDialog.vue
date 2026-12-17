<script setup lang="ts">
// The dialog that explains a restore (ADR 0028 § Restore). It lives in the page, and it decides nothing: **Restore…**
// calls `backups_restore`, and Rust asks in its own native dialog, built from its own plan under the backups lock.
// The native dialog is the one that confirms. This dialog lets the user choose a normal or an exact restore, and for an
// exact one it shows what `backups_restore_preview` says would be deleted. It then shows the progress, what the
// restore did, or why it stopped.
import XIcon from '@gtt/ui/icons/x.svg?component'
import { computed, nextTick, onMounted, ref, useId, watch } from 'vue'
import { commands } from '../bindings'
import { useModalKeys } from '../components/useModalKeys'
import { formatBytes } from '../format'
import { isoText, localDateTimeFormatter } from '../game/localTime'
import { toIpcError, unwrap } from '../ipc'
import type { RestorePreview, RestoreSummary, Snapshot } from '../models'
import BackupProgress from './BackupProgress.vue'
import { describeBackupError, describeRestoreError, isStale, type RestoreFailure } from './errors'
import type { BackupsModel } from './useBackups'
import { countWord, triggerWord } from './words'

const props = defineProps<{ snapshot: Snapshot; backups: BackupsModel }>()
const emit = defineEmits<{ close: [] }>()

const titleId = useId()
const introId = useId()
const radioId = useId()
const dialog = ref<HTMLElement | null>(null)
const closeButton = ref<HTMLButtonElement | null>(null)

const format = localDateTimeFormatter()
const time = computed(() => format(props.snapshot.created_at))

/** `choose` (the form), `running` (the command is in flight), `done` (a summary) or `stopped` (failed half way). */
const phase = ref<'choose' | 'running' | 'done' | 'stopped'>('choose')
const exact = ref(false)
const summary = ref<RestoreSummary | null>(null)
const summaryExact = ref(false)
const failure = ref<RestoreFailure | null>(null)

// What `backups_restore_preview` says about an exact restore.
const preview = ref<RestorePreview | null>(null)
const previewing = ref(false)
const previewError = ref<string | null>(null)

async function loadPreview(): Promise<void> {
  if (previewing.value) return
  previewing.value = true
  previewError.value = null
  preview.value = null
  try {
    preview.value = await unwrap(commands.backupsRestorePreview(props.snapshot.id, true))
  } catch (thrown) {
    const error = toIpcError(thrown)
    previewError.value = describeBackupError(
      error,
      'The files that would be deleted could not be listed.',
    )
    if (isStale(error)) await props.backups.reload()
  } finally {
    previewing.value = false
  }
}

watch(exact, (now) => {
  if (now && preview.value === null) void loadPreview()
})

const canRestore = computed(
  () =>
    phase.value === 'choose' &&
    !props.backups.busy &&
    (!exact.value || (preview.value !== null && !previewing.value)),
)

async function restore(): Promise<void> {
  if (!canRestore.value) return
  const wasExact = exact.value
  phase.value = 'running'
  failure.value = null
  try {
    const outcome = await props.backups.track(() =>
      unwrap(commands.backupsRestore(props.snapshot.id, wasExact)),
    )
    if (outcome.outcome === 'declined') {
      phase.value = 'choose' // The user said no in the native dialog. Nothing was written.
      return
    }
    summary.value = outcome.summary
    summaryExact.value = wasExact
    phase.value = 'done'
    await props.backups.reload()
  } catch (thrown) {
    const error = toIpcError(thrown)
    failure.value = describeRestoreError(error)
    phase.value = failure.value.halfWay ? 'stopped' : 'choose'
    if (isStale(error) || failure.value.halfWay) await props.backups.reload()
  } finally {
    props.backups.progress.end('restore')
    props.backups.progress.end('snapshot')
  }
}

function close(): void {
  if (phase.value !== 'running') emit('close')
}
useModalKeys(dialog, close)

/** The main control of the step has the focus: the radio of the form, or Close when the dialog only reports. */
async function focusMain(): Promise<void> {
  await nextTick()
  if (phase.value === 'done' || phase.value === 'stopped') closeButton.value?.focus()
  else dialog.value?.querySelector<HTMLInputElement>('input[type="radio"]:checked')?.focus()
}
onMounted(focusMain)
watch(phase, (now, before) => {
  // A form that is back after a refusal gets the focus on the alert's side of the page: the radio.
  if (before === 'running') void focusMain()
})

/** The `Before restore` snapshot that a restore made, if the list holds it. */
const preRestoreSnapshot = (id: string | null): Snapshot | undefined =>
  id === null ? undefined : props.backups.state.snapshots.find((s) => s.id === id)

const afterwards = computed(() => {
  const id = summary.value?.pre_restore_snapshot_id ?? null
  const found = preRestoreSnapshot(id)
  return { id, time: found === undefined ? null : format(found.created_at) }
})
const failedBefore = computed(() => {
  const id = failure.value?.preRestoreSnapshotId ?? null
  const found = preRestoreSnapshot(id)
  return { id, time: found === undefined ? null : format(found.created_at) }
})

const moreDeletes = computed(() =>
  preview.value === null
    ? 0
    : Math.max(0, preview.value.delete_count - preview.value.delete_paths.length),
)
</script>

<template>
  <div class="backdrop">
    <section
      ref="dialog"
      class="panel dialog"
      role="dialog"
      aria-modal="true"
      :aria-labelledby="titleId"
      :aria-describedby="introId"
    >
      <h2 :id="titleId">Restore a snapshot</h2>
      <p :id="introId">
        Snapshot from
        <time :datetime="isoText(snapshot.created_at) ?? undefined">{{ time }}</time> ({{
          triggerWord(snapshot.trigger)
        }}, {{ countWord(snapshot.file_count, 'file') }}, {{ formatBytes(snapshot.total_size) }}).
      </p>

      <template v-if="phase === 'choose' || phase === 'running'">
        <fieldset class="modes" :disabled="phase === 'running'">
          <legend class="field__label">How to restore</legend>
          <ul class="rows">
            <li class="row">
              <input
                :id="`${radioId}-normal`"
                v-model="exact"
                type="radio"
                :name="radioId"
                :value="false"
                :aria-describedby="`${radioId}-normal-help`"
              />
              <div class="row__main">
                <label class="modes__name" :for="`${radioId}-normal`">Restore the files</label>
                <p :id="`${radioId}-normal-help`" class="muted">
                  Writes the files of this snapshot into the save folder. Files that are not in the
                  snapshot stay.
                </p>
              </div>
            </li>
            <li class="row">
              <input
                :id="`${radioId}-exact`"
                v-model="exact"
                type="radio"
                :name="radioId"
                :value="true"
                :aria-describedby="`${radioId}-exact-help`"
              />
              <div class="row__main">
                <label class="modes__name" :for="`${radioId}-exact`">Restore exactly</label>
                <p :id="`${radioId}-exact-help`" class="muted">
                  Also deletes the files in the save folder that are not in the snapshot. Only files
                  that your include and exclude patterns cover are deleted. A link or a folder is
                  never deleted.
                </p>
              </div>
            </li>
          </ul>
        </fieldset>

        <div v-if="exact" class="preview">
          <p v-if="previewing" class="muted">Looking for the files that would be deleted…</p>
          <p v-else-if="previewError" class="alert" role="alert">
            {{ previewError }}
            <button type="button" class="btn btn--quiet" @click="loadPreview">Try again</button>
          </p>
          <template v-else-if="preview">
            <p>
              This restore writes {{ countWord(preview.write_count, 'file') }} ({{
                formatBytes(preview.write_bytes)
              }}).
            </p>
            <p v-if="preview.delete_count === 0">It deletes no file.</p>
            <template v-else>
              <p>
                It deletes {{ countWord(preview.delete_count, 'file') }} that
                {{ preview.delete_count === 1 ? 'is' : 'are' }} not in the snapshot:
              </p>
              <div class="list" role="region" tabindex="0" aria-label="Files that would be deleted">
                <ul class="list__items">
                  <li v-for="path in preview.delete_paths" :key="path">
                    <code>{{ path }}</code>
                  </li>
                </ul>
              </div>
              <p v-if="moreDeletes > 0" class="muted">and {{ moreDeletes }} more</p>
            </template>
            <template v-if="preview.links_left.length > 0">
              <p>
                {{ countWord(preview.links_left.length, 'link') }} in the save folder
                {{ preview.links_left.length === 1 ? 'is' : 'are' }} left as
                {{ preview.links_left.length === 1 ? 'it is' : 'they are' }}:
              </p>
              <ul class="list__items">
                <li v-for="path in preview.links_left" :key="path">
                  <code>{{ path }}</code>
                </li>
              </ul>
            </template>
          </template>
        </div>

        <p class="muted">
          A system dialog asks you to confirm first. Then GTT saves the files that are in the save
          folder now, as a Before restore snapshot, so that you can undo the restore. The game must
          not be running.
        </p>

        <template v-if="phase === 'running'">
          <BackupProgress
            v-if="backups.progress.running.restore !== undefined"
            label="Restoring"
            :progress="backups.progress.running.restore"
          />
          <BackupProgress
            v-else-if="backups.progress.running.snapshot !== undefined"
            label="Saving the files that are there now"
            :progress="backups.progress.running.snapshot"
          />
          <p v-else role="status">Waiting for you to confirm in the system dialog…</p>
        </template>
        <p v-if="failure && phase === 'choose'" class="alert" role="alert">{{ failure.message }}</p>

        <div class="form-actions">
          <button type="button" class="btn" :disabled="!canRestore" @click="restore">
            Restore…
          </button>
          <button
            type="button"
            class="btn btn--quiet"
            :disabled="phase === 'running'"
            @click="close"
          >
            <XIcon class="icon" />
            Cancel
          </button>
        </div>
      </template>

      <template v-else-if="phase === 'done' && summary">
        <div role="status" class="notice">
          <p>
            Restored: {{ countWord(summary.files_written, 'file') }} written<template
              v-if="summaryExact || summary.files_deleted > 0"
              >, {{ countWord(summary.files_deleted, 'file') }} deleted</template
            >.
          </p>
        </div>
        <p v-if="afterwards.id !== null">
          The files as they were before are in the snapshot Before restore<template
            v-if="afterwards.time"
          >
            from {{ afterwards.time }}</template
          >. You can restore that snapshot to undo this restore.
        </p>
        <p v-else class="muted">The save folder had no files, so no snapshot was made first.</p>
        <template v-if="summary.links_left.length > 0">
          <p>
            {{ countWord(summary.links_left.length, 'link') }} in the save folder
            {{ summary.links_left.length === 1 ? 'was' : 'were' }} left as
            {{ summary.links_left.length === 1 ? 'it is' : 'they are' }}:
          </p>
          <ul class="list__items">
            <li v-for="path in summary.links_left" :key="path">
              <code>{{ path }}</code>
            </li>
          </ul>
        </template>
        <template v-if="summary.not_deleted.length > 0">
          <p>
            {{ countWord(summary.not_deleted.length, 'file') }} that an exact restore would delete
            {{ summary.not_deleted.length === 1 ? 'was' : 'were' }} kept, because the snapshot made
            before the restore could not hold
            {{ summary.not_deleted.length === 1 ? 'it' : 'them' }}:
          </p>
          <ul class="list__items">
            <li v-for="path in summary.not_deleted" :key="path">
              <code>{{ path }}</code>
            </li>
          </ul>
        </template>
        <div class="form-actions">
          <button ref="closeButton" type="button" class="btn" @click="close">
            <XIcon class="icon" />
            Close
          </button>
        </div>
      </template>

      <template v-else-if="phase === 'stopped' && failure">
        <p class="alert" role="alert">
          {{ failure.message }} The restore stopped half way, and the files that it had written
          stay.
        </p>
        <p v-if="failedBefore.id !== null">
          The snapshot Before restore<template v-if="failedBefore.time">
            from {{ failedBefore.time }}</template
          >
          holds the files as they were. Restore it to go back.
        </p>
        <p v-else>
          The save folder had no files before the restore, so no snapshot was made first.
        </p>
        <div class="form-actions">
          <button ref="closeButton" type="button" class="btn" @click="close">
            <XIcon class="icon" />
            Close
          </button>
        </div>
      </template>
    </section>
  </div>
</template>

<style scoped>
/* A scrim made of the page's own background token, so every theme gets one that fits. */
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: grid;
  place-items: center;
  padding: 1rem;
  background: color-mix(in srgb, var(--color-background) 70%, transparent);
}

.dialog {
  width: 100%;
  max-width: 40rem;
  max-height: 100%;
  overflow-y: auto;
  box-shadow: var(--shadow-raised);
}

.modes {
  min-width: 0;
  margin: 0;
  padding: 0;
  border: 0;
}

.modes legend {
  margin-bottom: 0.5rem;
  padding: 0;
}

.modes__name {
  font-weight: 600;
}

.preview {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}

.list {
  max-height: 12rem;
  padding: 0.5rem;
  overflow-y: auto;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
}

.list__items {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.list__items code {
  padding: 0;
  background: none;
}
</style>
