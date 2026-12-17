<script setup lang="ts">
import { ref } from 'vue'
import { commands, type LinkId } from '../bindings'
import { toIpcError, unwrap } from '../ipc'

// A button that opens one of the app's fixed web pages in the system browser (ADR 0033). The page sends only the ID;
// Rust holds the address, opens it, and drops calls over its rate limit (`false`, which needs no text here). The
// window itself never navigates to a web address, so this is a button, not a link.

const props = defineProps<{ link: LinkId; label: string }>()

const busy = ref(false)
const error = ref<string | null>(null)

async function open(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    await unwrap(commands.linksOpen(props.link))
  } catch (thrown) {
    const failure = toIpcError(thrown)
    error.value =
      failure.code === 'links.open_failed'
        ? 'GTT could not open the page in a web browser.'
        : `The page could not be opened. ${failure.message}`
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="link-button">
    <button type="button" class="btn btn--quiet" :disabled="busy" @click="open">
      {{ label }}
    </button>
    <span v-if="error" class="link-button__error">{{ error }}</span>
  </div>
</template>

<style scoped>
.link-button {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
</style>
