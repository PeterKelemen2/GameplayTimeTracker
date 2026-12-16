<script setup lang="ts">
import { computed } from 'vue'
import { formatDuration, formatRelative } from '../format'
import GameIcon from '../components/GameIcon.vue'
import RunningBadge from '../components/RunningBadge.vue'
import type { GameSummary } from '../models'
import { useGameClock } from '../stores/playtime'

const props = defineProps<{
  game: GameSummary
  /** The time (Unix epoch milliseconds) that "last played" is measured against. */
  now: number
}>()

const { running, elapsedSeconds, totalWithRunning } = useGameClock(
  () => props.game.id,
  () => props.game.total_seconds,
)
const lastPlayed = computed(() =>
  running.value ? 'now' : formatRelative(props.game.last_played_at, props.now),
)
</script>

<template>
  <RouterLink
    class="card"
    :class="{ 'card--running': running }"
    to="game"
    :params="{ id: game.id }"
  >
    <GameIcon class="card__tile" :name="game.name" :file="game.icon_file" />
    <span class="card__body">
      <span class="card__name">{{ game.name }}</span>
      <span class="card__stats">
        <span>Playtime: <strong>{{ formatDuration(totalWithRunning) }}</strong></span>
        <span>Last played: <strong>{{ lastPlayed }}</strong></span>
      </span>
      <RunningBadge v-if="running" :seconds="elapsedSeconds" />
    </span>
  </RouterLink>
</template>

<style scoped>
.card {
  display: flex;
  align-items: center;
  gap: 1rem;
  padding: 1rem;
  border: 2px solid transparent;
  border-radius: var(--radius-lg);
  background: var(--card-background);
  box-shadow: var(--shadow-card);
  color: var(--color-text);
  text-decoration: none;
  transition:
    transform calc(150ms * var(--motion-scale)),
    box-shadow calc(150ms * var(--motion-scale));
}

.card:hover {
  transform: translateY(-2px);
  box-shadow: var(--shadow-raised);
}

.card--running {
  border-color: var(--color-running);
}

.card__tile {
  width: 4.5rem;
  height: 4.5rem;
}

.card__body {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  min-width: 0;
}

.card__name {
  font-size: 1.25rem;
  font-weight: 700;
  overflow-wrap: anywhere;
}

.card__stats {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1.25rem;
}
</style>
