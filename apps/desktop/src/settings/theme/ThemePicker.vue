<script setup lang="ts">
import { ref, useId } from 'vue'
import { toIpcError } from '../../ipc'
import { describeThemeError } from './errors'
import ThemeRow from './ThemeRow.vue'
import type { ThemesApi } from './useThemes'

// The theme picker: a System entry that follows the OS, and every theme of the core with its actions. Picking an
// entry calls `themes_set_active` and shows the core's answer (desktop.md § Themes).

const props = defineProps<{ themes: ThemesApi; editingId: string | null }>()
const emit = defineEmits<{ edit: [id: string] }>()

const ids = { radio: useId(), help: useId() }
const busy = ref(false)
const message = ref<string | null>(null)

// The radios are controlled: a click does not check one. They show the core's choice, so a refused choice leaves them
// as they were, and the new choice shows when the core has stored it.
async function pickSystem(event: Event): Promise<void> {
  event.preventDefault()
  if (props.themes.selectedId() === null || busy.value) return
  busy.value = true
  message.value = null
  try {
    await props.themes.select(null)
  } catch (thrown) {
    message.value = describeThemeError(toIpcError(thrown), 'The theme could not be changed.')
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <fieldset class="picker">
    <legend>Theme</legend>
    <ul class="rows">
      <li class="row picker__system">
        <input
          :id="ids.radio"
          type="radio"
          name="gtt-theme"
          :checked="themes.selectedId() === null"
          :disabled="busy"
          :aria-describedby="ids.help"
          @click="pickSystem"
        />
        <div class="row__main">
          <label class="picker__name" :for="ids.radio">System</label>
          <p :id="ids.help" class="muted">
            Follows your system's light or dark setting.
            <template v-if="themes.state.active && themes.selectedId() === null">
              Showing “{{ themes.state.active.name }}” now.
            </template>
          </p>
        </div>
        <span v-if="themes.selectedId() === null" class="tag">In use</span>
      </li>
      <ThemeRow
        v-for="theme in themes.state.themes"
        :key="theme.id"
        :theme="theme"
        :selected="themes.selectedId() === theme.id"
        :editing="editingId === theme.id"
        :themes="themes"
        @edit="emit('edit', $event)"
      />
    </ul>
    <p v-if="message" class="alert" role="alert">{{ message }}</p>
    <p class="muted">Built-in themes cannot be changed. Duplicate one to make your own.</p>
  </fieldset>
</template>

<style scoped>
.picker {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  margin: 0;
  padding: 0;
  border: 0;
  min-width: 0;
}

.picker legend {
  padding: 0;
  margin-bottom: 0.5rem;
  font-weight: 600;
}

.picker__name {
  font-weight: 600;
}

.picker__system p {
  margin: 0;
}
</style>
