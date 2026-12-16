<script setup lang="ts">
import { formatClock } from '../format'

defineProps<{ seconds: number }>()
</script>

<template>
  <span class="running">
    <span class="running__dot" aria-hidden="true"></span>
    <span class="running__label">Playing</span>
    {{ ' ' }}
    <span class="running__clock">{{ formatClock(seconds) }}</span>
  </span>
</template>

<style scoped>
.running {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
  color: var(--color-running);
  font-weight: 700;
}

.running__dot {
  width: 0.625rem;
  height: 0.625rem;
  border-radius: 50%;
  background: var(--color-running);
  animation: pulse calc(1600ms * var(--motion-scale)) ease-in-out infinite;
}

.running__clock {
  /* Digits of equal width keep the clock from jittering every second. */
  font-variant-numeric: tabular-nums;
}

@keyframes pulse {
  50% {
    opacity: 0.35;
  }
}
</style>
