<script setup lang="ts">
// The SteamGridDB match picker (ADR 0005, ADR 0020). The match is the game's identity for shared stats later, so
// the page never sets it by itself: the user searches, picks one result, and reads the wrong-pick warning before
// the page calls `assets_set_sgdb_id`. A refresh by name never stores an ID. Shown only when an API key is saved.
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { nextTick, ref, useId } from 'vue'
import { commands, type SgdbCandidate_Serialize as Candidate } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import type { GameDetail } from '../models'
import { describeAssetError } from './errors'

const props = defineProps<{ game: Pick<GameDetail, 'id' | 'name' | 'sgdb_id'> }>()
const emit = defineEmits<{ changed: [] }>()

/** Shown before a new match is applied (ADR 0005: "a wrong pick attaches the user to the wrong shared stats"). */
const WRONG_PICK_WARNING =
  'A wrong match attaches this game to the wrong game’s shared stats later. Check the name and the release year before you confirm.'

const ids = { query: useId(), results: useId(), download: useId() }

const query = ref(props.game.name)
/** The last search: `null` before the first one. */
const results = ref<Candidate[] | null>(null)
/** The result the user chose, while the warning waits for a confirmation. */
const pending = ref<Candidate | null>(null)
const alsoDownload = ref(true)
const busy = ref<string | null>(null)
const error = ref<string | null>(null)
const notice = ref<string | null>(null)

const confirmButton = ref<HTMLButtonElement | null>(null)

const describe = (candidate: Candidate): string =>
  candidate.year === null ? candidate.name : `${candidate.name} (${candidate.year})`

async function search(): Promise<void> {
  if (busy.value !== null) return
  busy.value = 'Searching SteamGridDB…'
  error.value = null
  notice.value = null
  pending.value = null
  try {
    results.value = await unwrap(commands.assetsSgdbSearch(query.value))
  } catch (thrown) {
    error.value = describeAssetError(toIpcError(thrown), 'The search failed.')
  } finally {
    busy.value = null
  }
}

async function choose(candidate: Candidate): Promise<void> {
  error.value = null
  notice.value = null
  pending.value = candidate
  await nextTick()
  confirmButton.value?.focus()
}

async function confirm(): Promise<void> {
  const candidate = pending.value
  if (candidate === null || busy.value !== null) return
  busy.value = 'Saving the match…'
  error.value = null
  try {
    await unwrap(commands.assetsSetSgdbId(props.game.id, candidate.id))
  } catch (thrown) {
    // The choice stays open, so the user can pick another result.
    error.value = describeAssetError(toIpcError(thrown), 'The match could not be saved.')
    busy.value = null
    return
  }
  pending.value = null
  results.value = null
  notice.value = `Matched to ${describe(candidate)}.`
  try {
    if (alsoDownload.value) {
      busy.value = 'Downloading from SteamGridDB…'
      await unwrap(commands.assetsRefresh(props.game.id, 'sgdb_full'))
      notice.value = `Matched to ${describe(candidate)}. Updated the images from SteamGridDB.`
    }
  } catch (thrown) {
    const reason = describeAssetError(toIpcError(thrown), '')
    error.value = `The match is saved, but the images could not be downloaded. ${reason}`
      .replace(/\s+/g, ' ')
      .trim()
  } finally {
    busy.value = null
    emit('changed')
  }
}

async function removeMatch(): Promise<void> {
  if (busy.value !== null) return
  busy.value = 'Removing the match…'
  error.value = null
  notice.value = null
  try {
    await unwrap(commands.assetsSetSgdbId(props.game.id, null))
    notice.value = 'Removed the match.'
    emit('changed')
  } catch (thrown) {
    error.value = describeAssetError(toIpcError(thrown), 'The match could not be removed.')
  } finally {
    busy.value = null
  }
}
</script>

<template>
  <section class="match" aria-labelledby="sgdb-match-title">
    <h3 id="sgdb-match-title">SteamGridDB match</h3>
    <p v-if="game.sgdb_id === null">
      This game has no SteamGridDB match. Downloading images then uses the best result for its name,
      and does not save it as the match.
    </p>
    <div v-else class="current">
      <p>Matched to SteamGridDB game <strong>{{ game.sgdb_id }}</strong>.</p>
      <button type="button" class="btn btn--quiet" :disabled="busy !== null" @click="removeMatch">
        <TrashIcon class="icon" />
        Remove match
      </button>
    </div>

    <form class="search" @submit.prevent="search">
      <div class="field">
        <label class="field__label" :for="ids.query">Search SteamGridDB</label>
        <input
          :id="ids.query"
          v-model="query"
          class="input"
          autocomplete="off"
          spellcheck="false"
          maxlength="100"
        />
      </div>
      <button type="submit" class="btn" :disabled="busy !== null">Search</button>
    </form>

    <p v-if="busy" class="muted" role="status">{{ busy }}</p>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>

    <p v-if="results !== null && results.length === 0" class="muted" role="status">
      SteamGridDB found no game with this name.
    </p>
    <ul v-else-if="results !== null" :id="ids.results" class="rows">
      <li v-for="candidate in results" :key="candidate.id" class="row">
        <div class="row__main">
          <strong>{{ candidate.name }}</strong>
          <span class="meta">
            <span v-if="candidate.year !== null" class="tag">{{ candidate.year }}</span>
            <span v-if="candidate.verified" class="tag">Verified</span>
          </span>
        </div>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="busy !== null"
          :aria-label="`Choose ${describe(candidate)}`"
          @click="choose(candidate)"
        >
          Choose
        </button>
      </li>
    </ul>

    <div v-if="pending" class="confirm" role="group" aria-label="Confirm the SteamGridDB match">
      <p>
        Use <strong>{{ describe(pending) }}</strong> as the SteamGridDB match for “{{ game.name }}”?
      </p>
      <p class="notice">{{ WRONG_PICK_WARNING }}</p>
      <div class="check">
        <input :id="ids.download" v-model="alsoDownload" type="checkbox" />
        <label :for="ids.download">Also download its icon and hero image</label>
      </div>
      <div class="form-actions">
        <button
          ref="confirmButton"
          type="button"
          class="btn btn--positive"
          :disabled="busy !== null"
          @click="confirm"
        >
          <CheckIcon class="icon" />
          Confirm match
        </button>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="busy !== null"
          @click="pending = null"
        >
          <XIcon class="icon" />
          Choose another
        </button>
      </div>
    </div>
  </section>
</template>

<style scoped>
/* The panel around it spaces the section; the section spaces its own parts. */
.match {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.current {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.75rem;
}

.search {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-end;
  gap: 0.75rem;
}

.search .field {
  flex: 1;
  min-width: 14rem;
}

.meta {
  display: flex;
  gap: 0.5rem;
}

.confirm {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  padding: 1rem;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-background);
}

.check {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
</style>
