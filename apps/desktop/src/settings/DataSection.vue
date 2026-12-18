<script setup lang="ts">
import { nextTick, ref, useId } from 'vue'
import LinkButton from '../components/LinkButton.vue'
import ImportSummary from '../transfer/ImportSummary.vue'
import LegacySummary from '../transfer/LegacySummary.vue'
import { useTransfer } from '../transfer/useTransfer'
import DeletedGames from './DeletedGames.vue'
import SettingToggle from './SettingToggle.vue'

// Data (frontend.md § Settings page, desktop.md § Export, import and database backup): the database backup toggle,
// the JSON export and import, and the import of Gameplay Time Tracker 2 data. Every file and folder comes from a
// picker that Rust opens, and every import asks in a native dialog before it writes (ADR 0014, ADR 0024,
// ADR 0027). The page sends no path and never confirms for the user. Text from a file is shown as text only.

const { busy, mode, result, exportAll, importFile, importLegacy } = useTransfer()
const idBase = useId()
const ids = { mode: `${idBase}-mode`, merge: `${idBase}-merge`, replace: `${idBase}-replace` }

const exportButton = ref<HTMLButtonElement | null>(null)
const importButton = ref<HTMLButtonElement | null>(null)
const legacyButton = ref<HTMLButtonElement | null>(null)

/**
 * Runs an action, then puts the focus back on the button that started it. A button that turns disabled while a picker
 * is open loses the focus, and the keyboard user would start again from the top of the page.
 */
async function run(action: () => Promise<void>, button: HTMLButtonElement | null): Promise<void> {
  await action()
  await nextTick()
  button?.focus()
}
</script>

<template>
  <section class="panel" aria-labelledby="settings-data">
    <h2 id="settings-data">Data</h2>

    <SettingToggle
      setting-key="data.backup_db_on_exit"
      label="Back up the database when GTT quits"
      help="GTT saves a copy of its database in the backups folder of its data folder. It makes at most one copy a day and keeps the last 7. An import makes its own backup first."
    />

    <div class="part" role="group" :aria-labelledby="`${idBase}-files`">
      <h3 :id="`${idBase}-files`">Export and import</h3>
      <p class="muted">
        Export saves your games, sessions, launch configs, process matchers, custom themes and
        settings in one file, with the paths of your programs. The file has no images and no
        secrets, and a session that is still running is left out. Import reads such a file. Before
        it changes anything, GTT asks you in a dialog, and it makes a backup of its database first.
      </p>

      <div role="radiogroup" :aria-labelledby="ids.mode">
        <p :id="ids.mode" class="modes__legend">When you import a file</p>
        <ul class="rows">
          <li class="row">
            <input
              :id="ids.merge"
              v-model="mode"
              type="radio"
              name="gtt-import-mode"
              value="merge"
              :disabled="busy"
              :aria-describedby="`${ids.merge}-help`"
            />
            <div class="row__main">
              <label class="modes__name" :for="ids.merge">Merge into my data</label>
              <p :id="`${ids.merge}-help`" class="muted">
                Adds what is new, and updates the games and themes that are in both. Nothing is
                deleted.
              </p>
            </div>
          </li>
          <li class="row">
            <input
              :id="ids.replace"
              v-model="mode"
              type="radio"
              name="gtt-import-mode"
              value="replace"
              :disabled="busy"
              :aria-describedby="`${ids.replace}-help`"
            />
            <div class="row__main">
              <label class="modes__name" :for="ids.replace">Replace all my data</label>
              <p :id="`${ids.replace}-help`" class="muted">
                Deletes every game with its sessions, launch configs and process matchers, every
                custom theme and the exported settings, then imports the file. It does not run while
                a game is running.
              </p>
            </div>
          </li>
        </ul>
      </div>

      <div class="form-actions">
        <button
          ref="exportButton"
          type="button"
          class="btn"
          aria-label="Export… all data"
          :disabled="busy"
          @click="run(exportAll, exportButton)"
        >
          Export…
        </button>
        <button
          ref="importButton"
          type="button"
          class="btn"
          aria-label="Import… from a GTT export file"
          :disabled="busy"
          @click="run(importFile, importButton)"
        >
          Import…
        </button>
      </div>

      <p v-if="result?.kind === 'exported'" class="notice" role="status">
        Exported your data to the file that you chose.
      </p>
      <div
        v-else-if="result?.kind === 'failed' && result.part === 'transfer'"
        class="alert"
        role="alert"
      >
        {{ result.failure.message }}
      </div>
      <ImportSummary v-else-if="result?.kind === 'imported'" :summary="result.summary" :level="4" />
    </div>

    <div class="part" role="group" :aria-labelledby="`${idBase}-legacy`">
      <h3 :id="`${idBase}-legacy`">Gameplay Time Tracker 2</h3>
      <p class="muted">
        Import the games, playtime, settings and themes of Gameplay Time Tracker 2.0.0. Choose the
        folder that holds its <code>data.json</code> and <code>settings.json</code>. On Windows, the
        picker starts where version 2 keeps them. GTT only reads the files, and asks you in a dialog
        before it imports. Run it again for games that are already imported, and it adds their save
        backup settings and nothing else.
      </p>
      <div class="form-actions">
        <button
          ref="legacyButton"
          type="button"
          class="btn"
          :disabled="busy"
          @click="run(importLegacy, legacyButton)"
        >
          Import from Gameplay Time Tracker 2…
        </button>
        <LinkButton link="import_guide" label="Read the import guide" />
      </div>

      <div v-if="result?.kind === 'failed' && result.part === 'legacy'" class="alert" role="alert">
        <p>{{ result.failure.message }}</p>
        <p v-if="result.failure.releaseUrl" class="release">
          Release page: <code>{{ result.failure.releaseUrl }}</code>
        </p>
        <LinkButton
          v-if="result.failure.link"
          class="release"
          :link="result.failure.link"
          label="Open the release page"
        />
      </div>
      <LegacySummary
        v-else-if="result?.kind === 'legacy'"
        :summary="result.summary"
        :shortcut="result.shortcut"
        :level="4"
      />
    </div>

    <DeletedGames />
  </section>
</template>

<style scoped>
.part {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.modes__legend {
  margin-bottom: 0.5rem;
  font-weight: 600;
}

.modes__name {
  font-weight: 600;
}

.release {
  margin-top: 0.25rem;
}
</style>
