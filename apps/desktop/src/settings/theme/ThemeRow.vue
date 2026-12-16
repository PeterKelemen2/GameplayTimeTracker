<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { nextTick, ref, useId } from 'vue'
import type { ThemeSummary_Serialize as ThemeSummary } from '../../bindings'
import { toIpcError, type IpcError } from '../../ipc'
import { describeThemeError } from './errors'
import type { ThemesApi } from './useThemes'

// One theme in the picker: the radio that makes it the active theme, and what can be done with it. Built-in themes
// are read-only: they can be picked, duplicated and exported, nothing else (ADR 0017).

const props = defineProps<{
  theme: ThemeSummary
  /** The pinned theme. */
  selected: boolean
  /** The theme the editor has open. */
  editing: boolean
  themes: ThemesApi
}>()
const emit = defineEmits<{ edit: [id: string] }>()

const ids = { radio: useId(), tag: useId(), rename: useId(), error: useId() }

const busy = ref(false)
const error = ref<IpcError | null>(null)
const message = ref<string | null>(null)
const renaming = ref(false)
const confirming = ref(false)

function fail(thrown: unknown, failure: string): void {
  const failed = toIpcError(thrown)
  message.value = describeThemeError(failed, failure)
  error.value = failed
  // The theme may be gone: show what is there now.
  if (failed.code === 'theme.not_found') void props.themes.reload()
}

function clear(): void {
  error.value = null
  message.value = null
}

// The radio is controlled: a click does not check it. It shows the core's choice, so a refused choice leaves it as it
// was, and the new choice shows when the core has stored it.
async function pick(event: Event): Promise<void> {
  event.preventDefault()
  if (props.selected || busy.value) return
  busy.value = true
  clear()
  try {
    await props.themes.select(props.theme.id)
  } catch (thrown) {
    fail(thrown, 'The theme could not be changed.')
  } finally {
    busy.value = false
  }
}

async function duplicate(): Promise<void> {
  if (busy.value) return
  busy.value = true
  clear()
  try {
    await props.themes.duplicate(props.theme.id)
  } catch (thrown) {
    fail(thrown, 'The theme could not be duplicated.')
  } finally {
    busy.value = false
  }
}

// Rename
const draft = ref('')
const nameInput = ref<HTMLInputElement | null>(null)
const renameButton = ref<HTMLButtonElement | null>(null)

async function startRename(): Promise<void> {
  clear()
  confirming.value = false
  draft.value = props.theme.name
  renaming.value = true
  await nextTick()
  nameInput.value?.focus()
  nameInput.value?.select()
}

async function stopRename(): Promise<void> {
  renaming.value = false
  clear()
  await nextTick()
  renameButton.value?.focus()
}

async function saveRename(): Promise<void> {
  if (busy.value) return
  if (draft.value.trim() === props.theme.name) return stopRename()
  busy.value = true
  clear()
  try {
    await props.themes.rename(props.theme.id, draft.value)
    await stopRename()
  } catch (thrown) {
    fail(thrown, 'The theme could not be renamed.')
  } finally {
    busy.value = false
  }
}

// Delete, with a confirm step in the page.
const cancelDelete = ref<HTMLButtonElement | null>(null)

async function askDelete(): Promise<void> {
  clear()
  renaming.value = false
  confirming.value = true
  await nextTick()
  cancelDelete.value?.focus() // The safe choice has the focus.
}

async function confirmDelete(): Promise<void> {
  if (busy.value) return
  busy.value = true
  clear()
  try {
    await props.themes.remove(props.theme.id)
  } catch (thrown) {
    fail(thrown, 'The theme could not be deleted.')
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <li class="theme row">
    <div class="theme__line">
      <input
        :id="ids.radio"
        type="radio"
        name="gtt-theme"
        :checked="selected"
        :disabled="busy"
        :aria-describedby="theme.is_builtin ? ids.tag : undefined"
        @click="pick"
      />
      <label class="theme__name" :for="ids.radio">{{ theme.name }}</label>
      <span v-if="theme.is_builtin" :id="ids.tag" class="tag">Built-in</span>
      <span v-if="selected" class="tag">In use</span>
      <div class="theme__actions">
        <button
          v-if="!theme.is_builtin"
          type="button"
          class="btn btn--quiet"
          :data-edit="theme.id"
          :disabled="editing"
          @click="emit('edit', theme.id)"
        >
          Edit<span class="visually-hidden"> “{{ theme.name }}”</span>
        </button>
        <button type="button" class="btn btn--quiet" :disabled="busy" @click="duplicate">
          Duplicate<span class="visually-hidden"> “{{ theme.name }}”</span>
        </button>
        <button
          v-if="!theme.is_builtin"
          ref="renameButton"
          type="button"
          class="btn btn--quiet"
          :disabled="busy"
          @click="startRename"
        >
          Rename<span class="visually-hidden"> “{{ theme.name }}”</span>
        </button>
        <button
          type="button"
          class="btn btn--quiet"
          :disabled="themes.files.busy"
          @click="themes.exportTheme(theme)"
        >
          Export…<span class="visually-hidden"> “{{ theme.name }}”</span>
        </button>
        <button
          v-if="!theme.is_builtin"
          type="button"
          class="btn btn--quiet"
          :disabled="busy"
          @click="askDelete"
        >
          Delete<span class="visually-hidden"> “{{ theme.name }}”</span>
        </button>
      </div>
    </div>

    <form
      v-if="renaming"
      class="theme__form"
      @submit.prevent="saveRename"
      @keydown.esc="stopRename"
    >
      <label class="visually-hidden" :for="ids.rename">New name of “{{ theme.name }}”</label>
      <input
        :id="ids.rename"
        ref="nameInput"
        v-model="draft"
        class="input theme__input"
        autocomplete="off"
        :aria-invalid="error !== null && error.code !== 'theme.not_found'"
        :aria-describedby="message ? ids.error : undefined"
      />
      <button type="submit" class="btn btn--positive" :disabled="busy">
        <CheckIcon class="icon" />
        Save
      </button>
      <button type="button" class="btn btn--quiet" @click="stopRename">
        <XIcon class="icon" />
        Cancel
      </button>
    </form>

    <div v-if="confirming" class="theme__form" role="group" :aria-label="`Delete “${theme.name}”`">
      <p>
        Delete “{{ theme.name }}”?
        <template v-if="selected">GTT then follows your system's light or dark setting.</template>
      </p>
      <button type="button" class="btn btn--negative" :disabled="busy" @click="confirmDelete">
        <TrashIcon class="icon" />
        Confirm delete
      </button>
      <button ref="cancelDelete" type="button" class="btn btn--quiet" @click="confirming = false">
        <XIcon class="icon" />
        Cancel
      </button>
    </div>

    <p v-if="message" :id="ids.error" class="alert theme__alert" role="alert">{{ message }}</p>
  </li>
</template>

<style scoped>
.theme {
  flex-direction: column;
  align-items: stretch;
}

.theme__line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem 0.75rem;
}

.theme__name {
  min-width: 0;
  font-weight: 600;
  overflow-wrap: anywhere;
}

.theme__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  margin-left: auto;
}

.theme__actions .btn {
  min-height: 2rem;
  padding: 0 0.75rem;
}

.theme__form {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.theme__input {
  flex: 1;
  min-width: 14rem;
}

.theme__alert {
  margin: 0;
}
</style>
