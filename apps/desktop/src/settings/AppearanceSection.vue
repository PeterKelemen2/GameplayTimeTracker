<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { commands, type ThemeProfile_Serialize as ThemeProfile } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeThemeError } from './theme/errors'
import ThemeEditor from './theme/ThemeEditor.vue'
import ThemePicker from './theme/ThemePicker.vue'
import { useThemes } from './theme/useThemes'

// Appearance (desktop.md § Themes): pick the theme, make and change custom themes, and import or export them.
// Files come from native pickers that Rust opens: this page sends no path (ADR 0014).

const themes = useThemes()
const root = ref<HTMLElement | null>(null)
const editing = ref<ThemeProfile | null>(null)
const editError = ref<string | null>(null)

onMounted(() => void themes.start())
onBeforeUnmount(() => themes.stop())

/** The name the list has now, so a rename shows in the editor's title. */
const editingName = computed(
  () => themes.state.themes.find((theme) => theme.id === editing.value?.id)?.name ?? '',
)

async function edit(id: string): Promise<void> {
  editError.value = null
  try {
    editing.value = await unwrap(commands.themesGet(id))
  } catch (thrown) {
    editError.value = describeThemeError(toIpcError(thrown), 'The theme could not be opened.')
  }
}

async function closeEditor(): Promise<void> {
  const id = editing.value?.id
  editing.value = null
  await nextTick()
  const button = [...(root.value?.querySelectorAll<HTMLElement>('[data-edit]') ?? [])].find(
    (element) => element.dataset['edit'] === id,
  )
  button?.focus()
}

// A theme that is deleted while it is open cannot be edited any more.
watch(
  () => themes.state.themes,
  (list) => {
    const open = editing.value
    if (open !== null && themes.state.loaded && !list.some((theme) => theme.id === open.id)) {
      editing.value = null
    }
  },
)
</script>

<template>
  <section ref="root" class="panel appearance" aria-labelledby="settings-appearance">
    <h2 id="settings-appearance">Appearance</h2>

    <p v-if="themes.state.error && !themes.state.loaded" class="alert" role="alert">
      Your themes could not be loaded. {{ themes.state.error.message }}
      <button type="button" class="btn btn--quiet" @click="themes.reload">Try again</button>
    </p>
    <p v-else-if="!themes.state.loaded" class="muted">Loading your themes…</p>
    <template v-else>
      <ThemePicker :themes="themes" :editing-id="editing?.id ?? null" @edit="edit" />

      <div class="form-actions">
        <button type="button" class="btn" :disabled="themes.files.busy" @click="themes.importTheme">
          Import…
        </button>
      </div>
      <p v-if="themes.files.error" class="alert" role="alert">{{ themes.files.error }}</p>
      <div v-if="themes.files.notice" class="notice" role="status">
        <p>{{ themes.files.notice }}</p>
        <template v-if="themes.files.issues.length > 0">
          <p>The file needed repairs. GTT used the built-in value for each of these:</p>
          <ul>
            <li v-for="(issue, index) in themes.files.issues" :key="index">{{ issue }}</li>
          </ul>
        </template>
      </div>
      <p v-if="editError" class="alert" role="alert">{{ editError }}</p>

      <ThemeEditor
        v-if="editing"
        :key="editing.id"
        :profile="editing"
        :name="editingName"
        @close="closeEditor"
      />
    </template>
  </section>
</template>
