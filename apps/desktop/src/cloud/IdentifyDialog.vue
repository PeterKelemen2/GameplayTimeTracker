<script setup lang="ts">
import XIcon from '@gtt/ui/icons/x.svg?component'
import { computed, onMounted, ref, useId } from 'vue'
import {
  commands,
  type MapChoice,
  type SgdbCandidate_Serialize as SgdbCandidate,
  type UserGame_Serialize as UserGame,
} from '../bindings'
import { useModalKeys } from '../components/useModalKeys'
import { toIpcError, unwrap } from '../ipc'
import { describeCloudError } from './errors'

// The Identify game dialog (ADR 0045, ADR 0020, frontend.md § Cloud section). A modal dialog in the page: it
// changes no local data except through `cloud_game_map`, and it never opens on its own. A wrong or missing
// identification attaches the game to the wrong shared stats and save history, so the warning comes first.
const props = defineProps<{ gameId: string; gameName: string }>()
const emit = defineEmits<{
  close: []
  /** The mapping changed (or the server did it), so the page must read it again. */
  changed: []
}>()

const titleId = useId()
const bodyId = useId()
const ids = { filter: useId(), search: useId() }
const dialog = ref<HTMLElement | null>(null)

const loading = ref(true)
const busy = ref(false)
const error = ref<string | null>(null)
const notice = ref<string | null>(null)
const auto = ref<UserGame | null>(null)
const candidates = ref<UserGame[]>([])
const userGames = ref<UserGame[]>([])
const filter = ref('')
const query = ref(props.gameName)
const results = ref<SgdbCandidate[] | null>(null)
const searchNote = ref<string | null>(null)

const filtered = computed(() => {
  const wanted = filter.value.trim().toLowerCase()
  return wanted === ''
    ? userGames.value
    : userGames.value.filter((g) => g.display_name.toLowerCase().includes(wanted))
})

const describeSgdb = (c: SgdbCandidate): string =>
  c.year === null ? c.name : `${c.name} (${c.year})`
const describeUserGame = (g: UserGame): string =>
  g.sgdb_id === null
    ? `${g.display_name} (not identified)`
    : `${g.display_name} (SteamGridDB ${g.sgdb_id})`

function close(): void {
  if (!busy.value) emit('close')
}
useModalKeys(dialog, close)

async function loadLists(): Promise<void> {
  loading.value = true
  const [found, all] = await Promise.allSettled([
    unwrap(commands.cloudGameCandidates(props.gameId)),
    unwrap(commands.cloudUserGames()),
  ])
  if (all.status === 'fulfilled') userGames.value = all.value
  else error.value = describeCloudError(toIpcError(all.reason), 'Your games could not be loaded.')
  if (found.status === 'fulfilled') {
    const answer = found.value
    if (answer.outcome === 'mapped') {
      auto.value = answer.user_game
      emit('changed')
    } else if (answer.outcome === 'needs_decision') {
      candidates.value = answer.candidates
    } else {
      notice.value = 'The server could not suggest a game for this one. Pick one below.'
    }
  } else {
    error.value = describeCloudError(
      toIpcError(found.reason),
      'The suggestions could not be loaded.',
    )
  }
  loading.value = false
}

async function searchSgdb(): Promise<void> {
  if (busy.value) return
  busy.value = true
  searchNote.value = null
  try {
    results.value = await unwrap(commands.assetsSgdbSearch(query.value))
  } catch (thrown) {
    results.value = null
    const failure = toIpcError(thrown)
    searchNote.value =
      failure.code === 'sgdb.no_key' || failure.code.startsWith('cloud.')
        ? 'SteamGridDB search is off. Save your SteamGridDB API key in Settings to use it, or pick a game above.'
        : `The search failed. ${failure.message}`
  } finally {
    busy.value = false
  }
}

async function pick(choice: MapChoice): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    await unwrap(commands.cloudGameMap(props.gameId, choice))
    emit('changed')
    emit('close')
  } catch (thrown) {
    const failure = toIpcError(thrown)
    error.value = describeCloudError(failure, 'The game could not be identified.')
    if (failure.code === 'cloud.user_game_not_found') {
      busy.value = false
      await loadLists()
    }
  } finally {
    busy.value = false
  }
}

onMounted(() => {
  void loadLists()
  dialog.value?.focus()
})
</script>

<template>
  <div class="backdrop">
    <section
      ref="dialog"
      class="panel dialog"
      role="dialog"
      aria-modal="true"
      tabindex="-1"
      :aria-labelledby="titleId"
      :aria-describedby="bodyId"
    >
      <h2 :id="titleId">Identify “{{ gameName }}”</h2>
      <div :id="bodyId" class="dialog__body">
        <p class="notice">
          A wrong or missing identification attaches this game to the wrong shared stats and save
          history. Check the name and the release year before you pick.
        </p>

        <p v-if="loading" class="muted" role="status">Asking the server…</p>
        <p v-if="auto" class="notice" role="status">
          Identified automatically as <strong>{{ auto.display_name }}</strong>.
        </p>
        <p v-if="notice" class="muted" role="status">{{ notice }}</p>
        <p v-if="error" class="alert" role="alert">{{ error }}</p>

        <template v-if="!auto && !loading">
          <section v-if="candidates.length > 0" aria-label="Suggested by the server">
            <h3>Suggested by the server</h3>
            <ul class="rows">
              <li v-for="g in candidates" :key="g.id" class="row">
                <span class="row__main">{{ describeUserGame(g) }}</span>
                <button
                  type="button"
                  class="btn btn--quiet"
                  :disabled="busy"
                  :aria-label="`Choose ${g.display_name}`"
                  @click="pick({ kind: 'user_game', user_game_id: g.id })"
                >
                  Choose
                </button>
              </li>
            </ul>
          </section>

          <section aria-label="Your games on the server">
            <h3>Your games on the server</h3>
            <div class="field">
              <label class="field__label" :for="ids.filter">Filter your games</label>
              <input :id="ids.filter" v-model="filter" class="input" autocomplete="off" />
            </div>
            <p v-if="filtered.length === 0" class="muted">No game matches.</p>
            <ul v-else class="rows">
              <li v-for="g in filtered" :key="g.id" class="row">
                <span class="row__main">{{ describeUserGame(g) }}</span>
                <button
                  type="button"
                  class="btn btn--quiet"
                  :disabled="busy"
                  :aria-label="`Use ${g.display_name}`"
                  @click="pick({ kind: 'user_game', user_game_id: g.id })"
                >
                  Use
                </button>
              </li>
            </ul>
          </section>

          <section aria-label="SteamGridDB">
            <h3>SteamGridDB</h3>
            <form class="search" @submit.prevent="searchSgdb">
              <div class="field">
                <label class="field__label" :for="ids.search">Search SteamGridDB</label>
                <input
                  :id="ids.search"
                  v-model="query"
                  class="input"
                  autocomplete="off"
                  maxlength="100"
                />
              </div>
              <button type="submit" class="btn" :disabled="busy">Search</button>
            </form>
            <p v-if="searchNote" class="muted" role="status">{{ searchNote }}</p>
            <p v-else-if="results !== null && results.length === 0" class="muted" role="status">
              SteamGridDB found no game with this name.
            </p>
            <ul v-else-if="results !== null" class="rows">
              <li v-for="r in results" :key="r.id" class="row">
                <span class="row__main">
                  {{ describeSgdb(r) }}<span v-if="r.verified" class="tag">Verified</span>
                </span>
                <button
                  type="button"
                  class="btn btn--quiet"
                  :disabled="busy"
                  :aria-label="`Pick ${describeSgdb(r)}`"
                  @click="pick({ kind: 'sgdb', sgdb_id: r.id })"
                >
                  Pick
                </button>
              </li>
            </ul>
          </section>
        </template>
      </div>

      <div class="form-actions">
        <button
          v-if="!auto"
          type="button"
          class="btn"
          :disabled="busy || loading"
          @click="pick({ kind: 'unidentified' })"
        >
          Keep as unidentified
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy" @click="close">
          <XIcon class="icon" />
          {{ auto ? 'Close' : 'Cancel' }}
        </button>
      </div>
    </section>
  </div>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: grid;
  place-items: center;
  padding: 1rem;
  background: color-mix(in srgb, var(--color-background) 70%, transparent);
}
.dialog {
  width: 100%;
  max-width: 40rem;
  max-height: 100%;
  overflow-y: auto;
  box-shadow: var(--shadow-raised);
}
.dialog__body {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.dialog__body p,
.dialog__body h3 {
  margin: 0;
}
.dialog__body section {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.search {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-end;
  gap: 0.75rem;
}
.search .field {
  flex: 1;
  min-width: 12rem;
}
</style>
