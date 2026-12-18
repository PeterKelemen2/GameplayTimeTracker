<script setup lang="ts">
// All sessions, newest first, paged, with a filter by game. Read-only (ADR 0048). The game names come from the games
// list and the device names from the devices list.
import { computed, onMounted, ref } from 'vue'
import type { UserGame } from '../api/bindings'
import { isApiError } from '../api/client'
import { listUserGames } from '../api/endpoints'
import FormField from '../components/FormField.vue'
import PageHeading from '../components/PageHeading.vue'
import SessionTable from '../components/SessionTable.vue'
import { useSessionFeed } from '../composables/useSessionFeed'
import { describeError } from '../messages'

const games = ref<UserGame[]>([])
const gamesError = ref<string | null>(null)
/** The empty string is "all games". */
const filter = ref('')
const feed = useSessionFeed(() => filter.value || null)
const gameNames = computed(() => new Map(games.value.map((g) => [g.id, g.display_name])))

onMounted(async () => {
  try {
    games.value = await listUserGames()
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    gamesError.value = describeError(thrown)
  }
})
</script>

<template>
  <section class="page">
    <PageHeading>Sessions</PageHeading>
    <p v-if="gamesError" class="alert" role="alert">{{ gamesError }}</p>
    <FormField v-slot="{ id }" label="Game">
      <select :id="id" v-model="filter" class="select">
        <option value="">All games</option>
        <option v-for="game in games" :key="game.id" :value="game.id">
          {{ game.display_name }}
        </option>
      </select>
    </FormField>
    <p v-if="feed.error.value" class="alert" role="alert">{{ feed.error.value }}</p>
    <p v-if="feed.loading.value && !feed.error.value" class="muted">Loading…</p>
    <p v-else-if="feed.sessions.value.length === 0 && !feed.error.value" class="muted">
      No sessions yet. They appear here after a desktop app syncs with this server.
    </p>
    <SessionTable
      v-else-if="feed.sessions.value.length > 0"
      :sessions="feed.sessions.value"
      :game-names="gameNames"
      :device-names="feed.deviceNames.value"
    />
    <div>
      <button
        v-if="feed.hasMore.value"
        type="button"
        class="btn btn--quiet"
        :disabled="feed.loadingMore.value"
        @click="feed.loadMore"
      >
        Load more
      </button>
    </div>
  </section>
</template>
