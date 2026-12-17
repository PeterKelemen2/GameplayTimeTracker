<script setup lang="ts">
// The frame of an import summary: a titled box on the page's own background, so the text in it is `text` or
// `textMuted` on `background` wherever the box sits (on a panel or on the page). The parts of a summary use
// `.part-title` and `.notes`, which the box styles. `level` is the level of the title: the box sits under the
// heading above it on the page, so the page's heading levels stay in order.
import { useId } from 'vue'

defineProps<{ title: string; level: 2 | 3 | 4 }>()

const titleId = useId()
</script>

<template>
  <section class="summary" :aria-labelledby="titleId">
    <h2 v-if="level === 2" :id="titleId" class="summary__title" tabindex="-1">{{ title }}</h2>
    <h3 v-else-if="level === 3" :id="titleId" class="summary__title" tabindex="-1">{{ title }}</h3>
    <h4 v-else :id="titleId" class="summary__title" tabindex="-1">{{ title }}</h4>
    <slot />
  </section>
</template>

<style scoped>
.summary {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  padding: 1rem;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-background);
  color: var(--color-text);
}

.summary__title {
  font-size: 1.125rem;
}

.summary :deep(.part-title) {
  margin: 0 0 0.25rem;
  font-weight: 600;
}

.summary :deep(.notes) {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin: 0;
  padding-left: 1.25rem;
}
</style>
