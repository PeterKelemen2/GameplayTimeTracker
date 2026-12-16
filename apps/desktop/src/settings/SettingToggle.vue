<script setup lang="ts">
import { computed, ref } from 'vue'
import { toIpcError } from '../ipc'
import { useSettings } from '../stores'

const props = defineProps<{
  /** The registry key of a boolean setting. */
  settingKey: string
  label: string
  help?: string
}>()

const settings = useSettings()
const checked = computed(() => settings.state.values[props.settingKey] === true)
const busy = ref(false)
const error = ref<string | null>(null)

async function toggle(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement
  const value = input.checked
  busy.value = true
  error.value = null
  try {
    await settings.set(props.settingKey, value)
  } catch (thrown) {
    error.value = toIpcError(thrown).message
  } finally {
    busy.value = false
    // The box shows what the core stored, not the click: after a refusal the stored value is unchanged, so Vue does
    // not patch `checked` again, and the box would keep showing the refused value.
    input.checked = checked.value
  }
}
</script>

<template>
  <div class="toggle">
    <label class="toggle__row">
      <input type="checkbox" :checked="checked" :disabled="busy" @change="toggle" />
      <span>{{ label }}</span>
    </label>
    <p v-if="help" class="muted toggle__help">{{ help }}</p>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.toggle {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}

.toggle__row {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}

.toggle__help {
  margin: 0 0 0 1.75rem;
}
</style>
