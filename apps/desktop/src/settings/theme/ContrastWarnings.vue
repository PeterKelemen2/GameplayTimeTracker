<script setup lang="ts">
import type { ContrastResult, Theme } from '@gtt/ui/theme'
import { TOKENS } from '@gtt/ui/theme'
import { computed, useId } from 'vue'
import { readToken } from './tokenValues'

// The color pairs of the draft that are hard to read (frontend.md § Accessibility baseline). A warning, never a
// blocker: the user can keep the theme as it is.

const props = defineProps<{ failures: ContrastResult[]; theme: Readonly<Theme> }>()

const headingId = useId()
const labels = new Map<string, string>(TOKENS.map((token) => [token.path, token.label]))

const rows = computed(() =>
  props.failures.map((failure) => ({
    key: `${failure.foreground}/${failure.background}`,
    foreground: labels.get(failure.foreground) ?? failure.foreground,
    foregroundColor: String(readToken(props.theme, failure.foreground) ?? ''),
    background: labels.get(failure.background) ?? failure.background,
    backgroundColor: String(readToken(props.theme, failure.background) ?? ''),
    ratio: failure.ratio.toFixed(2),
    minimum: failure.minimum,
  })),
)
</script>

<template>
  <section v-if="failures.length > 0" class="notice contrast" :aria-labelledby="headingId">
    <h4 :id="headingId" class="contrast__title">Contrast warnings ({{ failures.length }})</h4>
    <p class="muted">
      These pairs of colors are hard to read. GTT still saves the theme. Text needs a ratio of at
      least 4.5 to 1; other marks, such as the focus ring and progress bars, need 3 to 1.
    </p>
    <ul class="contrast__list">
      <li v-for="row in rows" :key="row.key">
        <strong>{{ row.foreground }}</strong> <code>{{ row.foregroundColor }}</code> on
        <strong>{{ row.background }}</strong> <code>{{ row.backgroundColor }}</code>:
        {{ row.ratio }} to 1, needs {{ row.minimum }} to 1
      </li>
    </ul>
  </section>
</template>

<style scoped>
.contrast {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}

.contrast__title {
  margin: 0;
  font-size: 1rem;
}

.contrast__list {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin: 0;
  padding-left: 1.25rem;
}
</style>
