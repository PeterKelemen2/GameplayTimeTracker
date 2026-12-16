<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { assetUrl, initialOf } from '../assets'

const props = defineProps<{
  name: string
  /** The absolute path of the stored icon (`icon_file`), or `null`. */
  file: string | null
}>()

const url = computed(() => assetUrl(props.file))
// An image that does not load (removed meanwhile, or not in the asset scope) falls back to the initial.
const failed = ref(false)
watch(url, () => (failed.value = false))
const initial = computed(() => initialOf(props.name))
</script>

<template>
  <span class="game-icon" aria-hidden="true">
    <img v-if="url && !failed" class="game-icon__image" :src="url" alt="" @error="failed = true" />
    <span v-else class="game-icon__initial">{{ initial }}</span>
  </span>
</template>

<style scoped>
.game-icon {
  display: flex;
  flex: none;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  border-radius: var(--radius-md);
  background: var(--color-surface);
}

.game-icon__image {
  width: 100%;
  height: 100%;
  object-fit: contain;
}

.game-icon__initial {
  /* Muted text, so it must be large text: 28 px bold (ADR 0012). The tile has its own surface background. */
  color: var(--color-text-muted);
  font-size: 1.75rem;
  font-weight: 700;
}
</style>
