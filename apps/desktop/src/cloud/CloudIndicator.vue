<script setup lang="ts">
import { computed } from 'vue'
import { useCloudStatus } from './useCloudStatus'

// The header indicator (frontend.md § Cloud section): "N changes waiting" while the outbox is not empty, and
// "Re-pair needed" while the server refuses this computer. Both link to Settings → Cloud.
const cloud = useCloudStatus()
const label = computed(() => {
  const status = cloud.state.status
  if (status === null) return null
  if (status.status === 'needs_reauth') return 'Re-pair needed'
  if (status.pending_changes > 0) {
    return `${status.pending_changes} ${status.pending_changes === 1 ? 'change' : 'changes'} waiting`
  }
  return null
})
</script>

<template>
  <RouterLink v-if="label" class="cloud-indicator" to="settings">{{ label }}</RouterLink>
</template>
