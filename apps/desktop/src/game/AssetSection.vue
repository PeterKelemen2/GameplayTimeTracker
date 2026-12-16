<script setup lang="ts">
// The images of one game: the hero banner and the icon, with the ways to change them (desktop.md § Assets).
// Refresh makes or fetches an image, Choose… opens a native picker from Rust (the page sends no path, ADR 0014),
// Remove clears one, and the SteamGridDB match picker sets the game's identity. The commands are the core's
// `assets_*`; the page learns of a change through `changed`, and the game page also reloads on `assets-changed`.
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import { computed, onMounted, ref } from 'vue'
import { heroBackground } from '../assets'
import { commands, type ImageKind, type RefreshMode, type RefreshOutcome } from '../bindings'
import GameIcon from '../components/GameIcon.vue'
import { toIpcError, unwrap } from '../ipc'
import type { GameDetail } from '../models'
import AssetMenu from './AssetMenu.vue'
import { describeAssetError } from './errors'
import SgdbMatchSection from './SgdbMatchSection.vue'

const props = defineProps<{ game: GameDetail }>()
const emit = defineEmits<{ changed: [] }>()

/** Whether an SGDB API key is saved. `null` until the status is known; the SGDB parts stay hidden until it is `true`. */
const hasKey = ref<boolean | null>(null)
onMounted(async () => {
  try {
    hasKey.value = (await unwrap(commands.secretsSgdbKeyStatus())).set
  } catch {
    hasKey.value = false // A status that cannot be read is no key: the Settings page shows the reason.
  }
})

/** What is running now, as text for the status line. `null`: nothing, and the controls are enabled. */
const busy = ref<string | null>(null)
const error = ref<string | null>(null)
const notice = ref<string | null>(null)

interface Done {
  /** Said after the change. `null`: nothing to say (the user closed the picker). */
  notice: string | null
  changed: boolean
}

async function run(status: string, failure: string, work: () => Promise<Done>): Promise<void> {
  if (busy.value !== null) return
  busy.value = status
  error.value = null
  notice.value = null
  try {
    const done = await work()
    notice.value = done.notice
    if (done.changed) emit('changed')
  } catch (thrown) {
    error.value = describeAssetError(toIpcError(thrown), failure)
  } finally {
    busy.value = null
  }
}

function updated(outcome: RefreshOutcome): string {
  if (outcome.icon_updated && outcome.hero_updated) return 'Updated the icon and the hero image.'
  if (outcome.icon_updated) return 'Updated the icon.'
  if (outcome.hero_updated) return 'Updated the hero image.'
  return 'Nothing changed.'
}

const REFRESH: Record<RefreshMode, { status: string; failure: string }> = {
  icon_from_exe: { status: 'Reading the icon…', failure: 'The icon could not be updated.' },
  hero_from_icon: {
    status: 'Making the hero image…',
    failure: 'The hero image could not be made.',
  },
  sgdb_full: {
    status: 'Downloading from SteamGridDB…',
    failure: 'The images could not be downloaded.',
  },
}

const menuItems = computed(() => [
  { id: 'icon_from_exe', label: 'Icon from the program' },
  {
    id: 'hero_from_icon',
    label: props.game.icon_file
      ? 'Hero image from the icon'
      : 'Hero image from the icon (needs an icon)',
    disabled: !props.game.icon_file,
  },
  ...(hasKey.value === true
    ? [{ id: 'sgdb_full', label: 'Icon and hero image from SteamGridDB' }]
    : []),
])

function refresh(id: string): Promise<void> {
  if (!(id in REFRESH)) return Promise.resolve()
  const mode = id as RefreshMode
  const { status, failure } = REFRESH[mode]
  return run(status, failure, async () => ({
    notice: updated(await unwrap(commands.assetsRefresh(props.game.id, mode))),
    changed: true,
  }))
}

const KIND_NAME: Record<ImageKind, string> = { icon: 'icon', hero: 'hero image' }

const choose = (kind: ImageKind) =>
  run(
    'Waiting for the file you pick…',
    `The ${KIND_NAME[kind]} could not be changed.`,
    async () => {
      // `null`: the user closed the picker (or one was open already). Nothing changed.
      const picked = await unwrap(commands.assetsSetCustomViaPicker(props.game.id, kind))
      return picked === null
        ? { notice: null, changed: false }
        : { notice: `Changed the ${KIND_NAME[kind]}.`, changed: true }
    },
  )

const clear = (kind: ImageKind) =>
  run('Removing…', `The ${KIND_NAME[kind]} could not be removed.`, async () => {
    await unwrap(commands.assetsClear(props.game.id, kind))
    return { notice: `Removed the ${KIND_NAME[kind]}.`, changed: true }
  })

const heroLabel = computed(() =>
  props.game.hero_file ? `Hero image of ${props.game.name}` : 'Default hero image',
)
</script>

<template>
  <section class="panel" aria-labelledby="assets-title">
    <h2 id="assets-title">Images</h2>

    <div
      class="hero"
      role="img"
      :aria-label="heroLabel"
      :style="{ '--hero': heroBackground(game.hero_file) }"
    ></div>

    <div class="kinds">
      <div class="kind">
        <GameIcon class="kind__icon" :name="game.name" :file="game.icon_file" />
        <div class="kind__body">
          <h3>Icon</h3>
          <p class="muted">Shown on the library card and next to the name.</p>
          <div class="form-actions">
            <button
              type="button"
              class="btn btn--quiet"
              :disabled="busy !== null"
              @click="choose('icon')"
            >
              Choose icon…
            </button>
            <button
              type="button"
              class="btn btn--quiet"
              :disabled="busy !== null || !game.icon_file"
              @click="clear('icon')"
            >
              <TrashIcon class="icon" />
              Remove icon
            </button>
          </div>
        </div>
      </div>
      <div class="kind">
        <div class="kind__body">
          <h3>Hero image</h3>
          <p class="muted">
            {{
              game.hero_file
                ? 'The wide banner above.'
                : 'The wide banner above. This game has none, so the default shows.'
            }}
          </p>
          <div class="form-actions">
            <button
              type="button"
              class="btn btn--quiet"
              :disabled="busy !== null"
              @click="choose('hero')"
            >
              Choose hero image…
            </button>
            <button
              type="button"
              class="btn btn--quiet"
              :disabled="busy !== null || !game.hero_file"
              @click="clear('hero')"
            >
              <TrashIcon class="icon" />
              Remove hero image
            </button>
          </div>
        </div>
      </div>
    </div>

    <div class="form-actions">
      <AssetMenu
        label="Refresh images"
        :items="menuItems"
        :disabled="busy !== null"
        @select="refresh"
      />
    </div>
    <p v-if="hasKey === false" class="muted">
      To download images from SteamGridDB, save an API key in
      <RouterLink to="settings">Settings</RouterLink>.
    </p>

    <p v-if="busy" class="muted" role="status">{{ busy }}</p>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>

    <SgdbMatchSection v-if="hasKey === true" :game="game" @changed="emit('changed')" />
  </section>
</template>

<style scoped>
/* `--hero` is the whole `background` value from `heroBackground()`: the image over the default hero. */
.hero {
  width: 100%;
  max-height: 18rem;
  aspect-ratio: 1920 / 620;
  border-radius: var(--radius-md);
  background: var(--hero);
}

.kinds {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(18rem, 1fr));
  gap: 1rem;
}

.kind {
  display: flex;
  align-items: flex-start;
  gap: 0.75rem;
}

.kind__icon {
  width: 4rem;
  height: 4rem;
}

.kind__body {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  min-width: 0;
}
</style>
