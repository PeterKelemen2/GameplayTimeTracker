<script setup lang="ts">
defineProps<{ playtime: string; lastPlayed: string }>()
</script>

<template>
  <span class="stats">
    <span><span class="stats__label">Playtime:</span> <strong>{{ playtime }}</strong></span>
    <span><span class="stats__label">Last played:</span> <strong>{{ lastPlayed }}</strong></span>
  </span>
</template>

<style scoped>
.stats {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1.25rem;
}

/* Muted text on the card gradient: its pair is in the contrast table (ADR 0017). */
.stats__label {
  color: var(--color-text-muted);
}
</style>
