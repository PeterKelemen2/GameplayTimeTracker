<script setup lang="ts">
import GameIcon from '../../components/GameIcon.vue'
import RunningBadge from '../../components/RunningBadge.vue'
import CardHero from './CardHero.vue'
import CardPlayButton from './CardPlayButton.vue'
import CardStats from './CardStats.vue'
import { useGameCard, type GameCardProps } from './useGameCard'

// The wide row (v2's horizontal card): the icon and the text on the left, the hero fading in on the right, with the
// Play button on top of it. The text never reaches the hero, so its contrast never depends on an image.
const props = defineProps<GameCardProps>()
const { running, elapsedSeconds, playtime, lastPlayed, playing, playErrorId, play } =
  useGameCard(props)
</script>

<template>
  <div class="card" :class="{ 'card--running': running }">
    <!-- Before the link: the link's stretched area must paint above the hero. -->
    <CardHero class="card__hero" :file="game.hero_file" fade="left" />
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
  --hero-width: min(14rem, 38%);
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1fr) var(--hero-width);
  border: 2px solid transparent;
  border-radius: var(--radius-lg);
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
  transform: translateY(-2px);
  box-shadow: var(--shadow-raised);
}

.card--running {
  border-color: var(--color-running);
}

.card__hero {
  grid-area: 1 / 2;
}

.card__link {
  display: flex;
  grid-area: 1 / 1;
  align-items: center;
  gap: 1rem;
  padding: 1rem;
  color: var(--color-text);
  text-decoration: none;
}

/* The whole card is the link's click target. */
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

.card__play {
  grid-area: 1 / 2;
  place-self: center end;
  margin-right: 1rem;
}

.card__alert {
  grid-area: 2 / 1 / 3 / -1;
  margin: 0 1rem 1rem;
}
</style>
