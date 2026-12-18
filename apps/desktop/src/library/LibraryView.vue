<script setup lang="ts">
import PlusIcon from '@gtt/ui/icons/plus.svg?component'
import { computed, ref } from 'vue'
import { useGames } from '../stores'
import { useCoarseNow } from '../stores/now'
import CloudIndicator from '../cloud/CloudIndicator.vue'
import { CARDS } from './cards'
import LegacyBanner from './LegacyBanner.vue'
import { useLayout } from './layout'
import { useAddGame } from './useAddGame'

const games = useGames()
const layout = useLayout()
// The card component of the chosen layout. All three take the same props.
const card = computed(() => CARDS[layout.value])
const now = useCoarseNow()
const add = useAddGame()
const heading = ref<HTMLElement | null>(null)
</script>

<template>
  <main class="page">
    <header class="page-header">
      <h1 ref="heading" tabindex="-1">Library</h1>
      <div class="page-header__actions">
        <CloudIndicator />
        <RouterLink to="stats">Stats</RouterLink>
        <RouterLink to="settings">Settings</RouterLink>
        <button type="button" class="btn" :disabled="add.state.busy" @click="add.pick">
          <PlusIcon class="icon" />
          Add game
        </button>
      </div>
    </header>

    <!-- The offer to import Gameplay Time Tracker 2 data. The focus goes to the heading when it closes. -->
    <LegacyBanner @closed="heading?.focus()" />

    <p v-if="add.state.error" class="alert" role="alert">{{ add.state.error }}</p>
    <p v-else-if="add.state.added" class="notice" role="status">
      Added “{{ add.state.added.name }}”.
      <RouterLink to="game" :params="{ id: add.state.added.id }">Open it</RouterLink>
      to check how GTT recognises its process.
    </p>

    <p v-if="!games.state.loaded && games.state.error" class="alert" role="alert">
      Your games could not be loaded. {{ games.state.error.message }}
      <button type="button" class="btn btn--quiet" @click="games.reload">Try again</button>
    </p>
    <p v-else-if="!games.state.loaded" class="muted">Loading your games…</p>
    <section v-else-if="games.state.games.length === 0" class="panel empty">
      <h2>No games yet</h2>
      <p>
        Press <strong>Add game</strong> and choose the program that starts your game: an
        <code>.exe</code> file on Windows, or the game's executable on Linux (a Wine or Proton game
        is an <code>.exe</code> file too). GTT then counts the time while that program, or another
        program in its folder, runs.
      </p>
      <p>
        You can also choose a shortcut: a <code>.lnk</code> or <code>.url</code> file on Windows, or
        a <code>.desktop</code> file on Linux. A shortcut that starts the game through Steam,
        another launcher or a link adds no process matcher: add one on the game's page.
      </p>
      <p>
        GTT recognises a game by its process. After you add one, open it to see or change its
        process matchers.
      </p>
    </section>
    <ul v-else class="cards" :class="`cards--${layout}`">
      <li v-for="game in games.state.games" :key="game.id">
        <component :is="card" :game="game" :now="now" />
      </li>
    </ul>
  </main>
</template>

<style scoped>
/* The grid suits the card: wide rows in one column, tall tiles side by side, dense lines close together. */
.cards {
  display: grid;
  gap: 1rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.cards--horizontal {
  grid-template-columns: minmax(0, 1fr);
}

.cards--vertical {
  grid-template-columns: repeat(auto-fill, minmax(14rem, 1fr));
}

.cards--compact {
  grid-template-columns: minmax(0, 1fr);
  gap: 0.5rem;
}

/* Tiles of one row have the same height, so the Play buttons line up. */
.cards > li {
  display: grid;
}

.page-header__actions {
  display: flex;
  align-items: center;
  gap: 1rem;
}

.empty {
  max-width: 40rem;
}
</style>
