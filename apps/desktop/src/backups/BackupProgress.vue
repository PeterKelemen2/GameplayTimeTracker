<script setup lang="ts">
// The progress of a snapshot, a restore or a move (`backup-progress`). The stable first line is the live region, and
// the numbers under the bar are not, so a screen reader does not read every update.
import { computed } from 'vue'
import { formatBytes } from '../format'
import type { Progress } from './useBackupProgress'
import { countWord } from './words'

const props = defineProps<{
  /** What is going on, as the first line: "Backing up", "Restoring", "Moving the backups". */
  label: string
  /** `null` before the first event: the bar has no value yet. */
  progress: Progress | null
}>()

/** The share of the work that is done, or `null` while the totals are not known. */
const fraction = computed(() => {
  const p = props.progress
  if (p === null) return null
  if (p.totalBytes > 0) return Math.min(1, p.doneBytes / p.totalBytes)
  if (p.totalFiles > 0) return Math.min(1, p.doneFiles / p.totalFiles)
  return null
})

const detail = computed(() => {
  const p = props.progress
  if (p === null || p.totalFiles === 0) return ''
  const files = `${p.doneFiles} of ${countWord(p.totalFiles, 'file')}`
  return p.totalBytes > 0
    ? `${files} (${formatBytes(p.doneBytes)} of ${formatBytes(p.totalBytes)})`
    : files
})
</script>

<template>
  <div class="progress">
    <p role="status">{{ label }}…</p>
    <progress
      :aria-label="label"
      :value="fraction ?? undefined"
      :max="fraction === null ? undefined : 1"
    />
    <p v-if="detail" class="muted">{{ detail }}</p>
  </div>
</template>

<style scoped>
.progress {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}

.progress progress {
  width: 100%;
}
</style>
