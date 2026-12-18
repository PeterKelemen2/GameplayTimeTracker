<script setup lang="ts">
import { ref } from 'vue'
import { commands, type BackfillChoice } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import { describeCloudError } from './errors'

// The question after the first connect (ADR 0047): what happens to the sessions that already exist.
const emit = defineEmits<{ answered: [] }>()
const busy = ref(false)
const error = ref<string | null>(null)

async function choose(choice: BackfillChoice): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    await unwrap(commands.cloudBackfill(choice))
    emit('answered')
  } catch (thrown) {
    error.value = describeCloudError(toIpcError(thrown), 'The choice could not be saved.')
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="backfill" role="group" aria-labelledby="cloud-backfill">
    <h3 id="cloud-backfill">Which sessions should GTT upload?</h3>
    <ul class="rows">
      <li class="row">
        <div class="row__main">
          <strong>All sessions</strong>
          <p class="muted">Uploads every session you have already recorded, and every new one.</p>
        </div>
        <button type="button" class="btn" :disabled="busy" @click="choose('all')">
          All sessions
        </button>
      </li>
      <li class="row">
        <div class="row__main">
          <strong>From now on</strong>
          <p class="muted">Uploads only the sessions that end after this moment.</p>
        </div>
        <button type="button" class="btn" :disabled="busy" @click="choose('from_now')">
          From now on
        </button>
      </li>
      <li class="row">
        <div class="row__main">
          <strong>None</strong>
          <p class="muted">Turns session sync off. You can turn it on later in this section.</p>
        </div>
        <button type="button" class="btn" :disabled="busy" @click="choose('none')">None</button>
      </li>
    </ul>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
  </div>
</template>

<style scoped>
.backfill {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.backfill p {
  margin: 0;
}
</style>
