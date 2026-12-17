<script setup lang="ts">
// The settings of a game's save backups (ADR 0028 § The config, ADR 0029): the auto trigger, the globs and the two
// retention policies. One **Save settings** button sends what changed (`backups_config_update`, where a field that is
// left out stays as it is). The page checks the numbers first, so a message names the field. The core decides, and
// it is the one that checks the globs: its message is shown under the box. A retention that keeps fewer snapshots
// is asked about in a native dialog that Rust shows; when the user says no there, the answer is `declined`, nothing
// is stored, and the form keeps the values the user typed.
import { nextTick, reactive, ref, toRaw, useId, watch } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { BackupConfig } from '../models'
import { describeBackupError, isStale } from './errors'
import RetentionPolicy from './RetentionPolicy.vue'
import {
  buildPatch,
  isField,
  mergeDraft,
  MIN_SESSION_MINUTES_MAX,
  toDraft,
  type Problems,
} from './settings'
import type { BackupsModel } from './useBackups'

const props = defineProps<{ gameId: string; config: BackupConfig; backups: BackupsModel }>()

const ids = {
  minutes: useId(),
  minutesError: useId(),
  include: useId(),
  includeHint: useId(),
  includeError: useId(),
  exclude: useId(),
  excludeHint: useId(),
  excludeError: useId(),
}

const draft = reactive(toDraft(props.config))
/** What the form showed when the user last saw the stored config, to tell an edit from a stored change. */
let baseline = toDraft(props.config)

function show(config: BackupConfig): void {
  baseline = toDraft(config)
  Object.assign(draft, structuredClone(baseline))
}

// A change of the stored config (this page, another window, an import) fills the form, field by field: a field that
// the user has edited keeps the edit.
watch(
  () => props.config,
  (config) => {
    const next = toDraft(config)
    Object.assign(draft, mergeDraft(toRaw(draft), baseline, next))
    baseline = next
  },
)

const problems = ref<Problems>({})
const formError = ref<string | null>(null)
const saved = ref(false)
/** The user said no to the native question about a stricter retention: nothing was stored. */
const declined = ref(false)

/** An edit hides the line about the last save. */
function clearStatus(): void {
  saved.value = false
  declined.value = false
}
const saving = ref(false)
const saveButton = ref<HTMLButtonElement | null>(null)

const formElement = ref<HTMLFormElement | null>(null)

/** The first box with a problem, in the order of the page, gets the focus, so a keyboard or screen reader user lands on it. */
async function focusFirstProblem(): Promise<void> {
  await nextTick()
  formElement.value?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus()
}

function showCoreError(error: IpcError): void {
  const field = error.code === 'validation.invalid' ? error.detail('field') : null
  if (isField(field)) {
    problems.value = { [field]: describeBackupError(error, '') }
  } else {
    formError.value = describeBackupError(error, 'The settings could not be saved.')
  }
}

async function save(): Promise<void> {
  if (saving.value || props.backups.busy) return
  problems.value = {}
  formError.value = null
  saved.value = false
  declined.value = false
  const { patch, problems: found } = buildPatch(props.config, draft)
  if (Object.keys(found).length > 0) {
    problems.value = found
    await focusFirstProblem()
    return
  }
  if (Object.keys(patch).length === 0) {
    show(props.config) // Nothing changed, or only blanks.
    saved.value = true
    return
  }
  saving.value = true
  try {
    const outcome = await props.backups.track(() =>
      unwrap(commands.backupsConfigUpdate(props.gameId, patch)),
    )
    if (outcome.outcome === 'declined') {
      // The draft stays as the user typed it, so a second Save asks again.
      declined.value = true
    } else {
      props.backups.setConfig(outcome.config)
      show(outcome.config)
      saved.value = true
    }
  } catch (thrown) {
    const error = toIpcError(thrown)
    showCoreError(error)
    if (isStale(error)) await props.backups.reload()
  } finally {
    saving.value = false
  }
  // The boxes and the button were disabled and lost the focus. A box with a problem has it, or else the button.
  await nextTick()
  const problem = formElement.value?.querySelector<HTMLElement>('[aria-invalid="true"]')
  ;(problem ?? saveButton.value)?.focus()
}
</script>

<template>
  <form
    ref="formElement"
    class="form"
    novalidate
    @input="clearStatus"
    @change="clearStatus"
    @submit.prevent="save"
  >
    <label class="check">
      <input v-model="draft.autoEnabled" type="checkbox" :disabled="saving" />
      <span>Back up automatically when a play session ends</span>
    </label>
    <div class="field">
      <p class="min__sentence">
        <span>Only after sessions of at least</span>
        <label class="visually-hidden" :for="ids.minutes"
          >Shortest session that starts an automatic backup, in minutes</label
        >
        <input
          :id="ids.minutes"
          v-model="draft.minSessionMinutes"
          type="number"
          min="0"
          :max="MIN_SESSION_MINUTES_MAX"
          step="1"
          inputmode="numeric"
          class="input min__count"
          :disabled="saving"
          :aria-invalid="problems.min_session_minutes !== undefined"
          :aria-describedby="problems.min_session_minutes ? ids.minutesError : undefined"
        />
        <span>minutes.</span>
      </p>
      <p v-if="problems.min_session_minutes" :id="ids.minutesError" class="alert" role="alert">
        {{ problems.min_session_minutes }}
      </p>
    </div>

    <div class="form-row">
      <div class="field">
        <label class="field__label" :for="ids.include">Include only these files</label>
        <textarea
          :id="ids.include"
          v-model="draft.include"
          class="input globs"
          rows="3"
          spellcheck="false"
          :disabled="saving"
          :aria-invalid="problems.include_globs !== undefined"
          :aria-describedby="`${ids.includeHint}${problems.include_globs ? ` ${ids.includeError}` : ''}`"
        />
        <p :id="ids.includeHint" class="field__hint">
          One pattern on each line, such as <code>*.sav</code>. Leave it empty to take every file.
        </p>
        <p v-if="problems.include_globs" :id="ids.includeError" class="alert" role="alert">
          {{ problems.include_globs }}
        </p>
      </div>
      <div class="field">
        <label class="field__label" :for="ids.exclude">Leave out these files</label>
        <textarea
          :id="ids.exclude"
          v-model="draft.exclude"
          class="input globs"
          rows="3"
          spellcheck="false"
          :disabled="saving"
          :aria-invalid="problems.exclude_globs !== undefined"
          :aria-describedby="`${ids.excludeHint}${problems.exclude_globs ? ` ${ids.excludeError}` : ''}`"
        />
        <p :id="ids.excludeHint" class="field__hint">
          One pattern on each line, such as <code>cache/**</code>. A file that matches is not backed
          up.
        </p>
        <p v-if="problems.exclude_globs" :id="ids.excludeError" class="alert" role="alert">
          {{ problems.exclude_globs }}
        </p>
      </div>
    </div>
    <p class="field__hint">
      Patterns match the path of a file inside the save folder, with <code>/</code> between folders.
    </p>

    <div class="policies">
      <RetentionPolicy
        v-model:last="draft.auto.last"
        v-model:days="draft.auto.days"
        v-model:rule="draft.auto.rule"
        title="Automatic snapshots"
        hint="Leave a number empty for no limit."
        :last-problem="problems.auto_keep_last"
        :days-problem="problems.auto_keep_days"
        :disabled="saving"
      />
      <RetentionPolicy
        v-model:last="draft.manual.last"
        v-model:days="draft.manual.days"
        v-model:rule="draft.manual.rule"
        title="Manual snapshots"
        hint="Leave a number empty for no limit. This also covers the Before restore snapshots."
        :last-problem="problems.manual_keep_last"
        :days-problem="problems.manual_keep_days"
        :disabled="saving"
      />
    </div>
    <p class="field__hint">
      With <strong>or</strong>, a snapshot stays when either limit keeps it. With
      <strong>and</strong>, it stays only when both do. The newest snapshot of a game is never
      deleted. A change applies after the next snapshot, or in the daily cleanup.
    </p>

    <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
    <div role="status">
      <p v-if="saved" class="notice">The settings are saved.</p>
      <p v-else-if="declined" class="field__hint">
        Nothing was changed. The values above are not saved yet.
      </p>
    </div>
    <div class="form-actions">
      <button ref="saveButton" type="submit" class="btn" :disabled="saving || backups.busy">
        Save settings
      </button>
    </div>
  </form>
</template>

<style scoped>
.check {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}

.min__sentence {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.min__count {
  width: 6rem;
}

.policies {
  display: flex;
  flex-direction: column;
  gap: 1rem;
}

.globs {
  min-height: 5rem;
  padding-top: 0.5rem;
  padding-bottom: 0.5rem;
  font-family: ui-monospace, monospace;
  resize: vertical;
}
</style>
