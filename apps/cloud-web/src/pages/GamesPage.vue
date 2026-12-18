<script setup lang="ts">
// The user's games with their total time, last played and whether the game is identified. Read-only (ADR 0048).
import { computed, onMounted, ref } from 'vue'
import type { GameTotals, UserGame } from '../api/bindings'
import { isApiError } from '../api/client'
import { getGameTotals, listUserGames } from '../api/endpoints'
import PageHeading from '../components/PageHeading.vue'
import { browserTimeZone, formatDateTime, formatDuration } from '../format'
import { describeError } from '../messages'

const games = ref<UserGame[] | null>(null)
const totals = ref<GameTotals[]>([])
const error = ref<string | null>(null)

const rows = computed(() =>
  (games.value ?? []).map((game) => {
    const found = totals.value.find((t) => t.user_game_id === game.id)?.totals
    return { game, seconds: found?.total_seconds ?? 0, lastPlayed: found?.last_played ?? null }
  }),
)

onMounted(async () => {
  try {
    const [list, perGame] = await Promise.all([listUserGames(), getGameTotals(browserTimeZone())])
    totals.value = perGame
    games.value = list
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
  }
})
</script>

<template>
  <section class="page">
    <PageHeading>Games</PageHeading>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <p v-else-if="games === null" class="muted">Loading…</p>
    <p v-else-if="games.length === 0" class="muted">
      You have no games yet. Games appear here after a desktop app syncs with this server.
    </p>
    <ul v-else class="rows">
      <li v-for="row in rows" :key="row.game.id" class="row">
        <div class="row__main">
          <RouterLink to="game" :params="{ id: row.game.id }">{{
            row.game.display_name
          }}</RouterLink>
          <span class="muted">
            {{ formatDuration(row.seconds) }} played
            <template v-if="row.lastPlayed">
              · Last played {{ formatDateTime(row.lastPlayed) }}</template
            >
          </span>
        </div>
        <span class="tag">{{ row.game.game_id ? 'Identified' : 'Not identified' }}</span>
      </li>
    </ul>
  </section>
</template>
