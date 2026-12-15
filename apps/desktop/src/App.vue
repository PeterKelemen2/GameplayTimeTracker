<script setup lang="ts">
import PlayIcon from '@gtt/ui/icons/play.svg?component'
</script>

<template>
  <main class="app">
    <PlayIcon class="icon" />
    <h1>Gameplay Time Tracker</h1>
  </main>
</template>

<style scoped>
.app {
  --icon-size: 2rem;

  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding: 1rem;
  font-family: system-ui, sans-serif;
}

.icon {
  width: var(--icon-size);
  height: var(--icon-size);
}

h1 {
  margin: 0;
  font-size: 1.5rem;
}
</style>
