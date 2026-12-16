<script setup lang="ts">
import GameIcon from '../../components/GameIcon.vue'
import RunningBadge from '../../components/RunningBadge.vue'
import CardPlayButton from './CardPlayButton.vue'
import CardStats from './CardStats.vue'
import { useGameCard, type GameCardProps } from './useGameCard'

// The dense one-line row (v2's compact card): no hero, and a small icon. The text wraps under the name when the
// window is narrow.
const props = defineProps<GameCardProps>()
const { running, elapsedSeconds, playtime, lastPlayed, playing, playErrorId, play } =
  useGameCard(props)
</script>

<template>
  <div class="card" :class="{ 'card--running': running }">
    <RouterLink class="card__link" to="game" :params="{ id: game.id }">
      <GameIcon class="card__tile" :name="game.name" :file="game.icon_file" />
      <span class="card__body">
        <span class="card__name">{{ game.name }}</span>
        <CardStats :playtime="playtime" :last-played="lastPlayed" />
        <RunningBadge v-if="running" :seconds="elapsedSeconds" />
      </span>
    </RouterLink>
    <CardPlayButton
      class="card__play"
      :name="game.name"
      :busy="playing.state.busy"
      :running="running"
      :described-by="playing.state.message ? playErrorId : undefined"
      @play="play"
    />
    <p v-if="playing.state.message" :id="playErrorId" class="alert card__alert" role="alert">
      {{ playing.state.message }}
    </p>
  </div>
</template>

<style scoped>
.card {
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: center;
  gap: 0.5rem 0.75rem;
  padding: 0.5rem 0.75rem;
  border: 2px solid transparent;
  border-radius: var(--radius-md);
  background: var(--card-background);
  /* The border is transparent: let the gradient run under it, or its first color shows as a thin line. */
  background-origin: border-box;
  /* Clips the hero to the rounded corners. The focus ring is the card's own outline, which this does not clip. */
  overflow: hidden;
  box-shadow: var(--shadow-card);
  color: var(--color-text);
  transition:
    transform calc(150ms * var(--motion-scale)),
    box-shadow calc(150ms * var(--motion-scale));
}

.card:hover {
  transform: translateY(-1px);
  box-shadow: var(--shadow-raised);
}

.card--running {
  border-color: var(--color-running);
}

.card__link {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  min-width: 0;
  color: var(--color-text);
  text-decoration: none;
}

/* The whole row is the link's click target. */
.card__link::after {
  content: '';
  position: absolute;
  inset: 0;
}

/*
 * The focus ring goes around the card, not around the text. An engine without `:has` keeps the ring that
 * base.css draws around the link.
 */
@supports selector(:has(*)) {
  .card__link:focus-visible {
    outline: none;
  }

  .card:has(.card__link:focus-visible) {
    outline: 2px solid var(--color-focus-ring);
    outline-offset: 2px;
  }
}

.card__tile {
  width: 2.5rem;
  height: 2.5rem;
}

.card__body {
  display: flex;
  flex: 1;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.125rem 1.25rem;
  min-width: 0;
}

.card__name {
  flex: 1 1 10rem;
  font-weight: 700;
  overflow-wrap: anywhere;
}

.card__alert {
  grid-column: 1 / -1;
  margin: 0;
}
</style>
