<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import PlusIcon from '@gtt/ui/icons/plus.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { computed, ref, useId } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { Matcher, MatcherKind } from '../models'
import { isWindows } from '../platform'
import { describeError, invalidField } from './errors'
import { MATCHER_KINDS } from './matcherKinds'

const props = defineProps<{ gameId: string; matcher?: Matcher }>()
const emit = defineEmits<{ done: []; cancel: [] }>()

const kindId = useId()
const valueId = useId()
const hintId = useId()
const errorId = useId()

const kind = ref<MatcherKind>(props.matcher?.kind ?? 'exe_name')
const value = ref(props.matcher?.value ?? '')
const busy = ref(false)
const error = ref<IpcError | null>(null)

const info = computed(() => MATCHER_KINDS[kind.value])
const example = computed(() => (isWindows() ? info.value.exampleWindows : info.value.example))
const field = computed(() => invalidField(error.value))

async function submit(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    if (props.matcher === undefined) {
      await unwrap(commands.processesCreate(props.gameId, { kind: kind.value, value: value.value }))
      value.value = '' // Ready for the next one; the kind stays.
    } else {
      // Only what changed, so the core checks only that.
      const patch: { kind?: MatcherKind; value?: string } = {}
      if (kind.value !== props.matcher.kind) patch.kind = kind.value
      if (value.value !== props.matcher.value) patch.value = value.value
      if (Object.keys(patch).length > 0)
        await unwrap(commands.processesUpdate(props.matcher.id, patch))
    }
    emit('done')
  } catch (thrown) {
    error.value = toIpcError(thrown)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <form class="form" @submit.prevent="submit" @keydown.esc="matcher && emit('cancel')">
    <div class="form-row">
      <div class="field">
        <label class="field__label" :for="kindId">Match by</label>
        <select
          :id="kindId"
          v-model="kind"
          class="select"
          :aria-describedby="hintId"
          :aria-invalid="field === 'kind'"
        >
          <option v-for="(item, key) in MATCHER_KINDS" :key="key" :value="key">
            {{ item.label }}
          </option>
        </select>
        <p :id="hintId" class="field__hint">{{ info.help }}</p>
      </div>
      <div class="field">
        <label class="field__label" :for="valueId">Value</label>
        <input
          :id="valueId"
          v-model="value"
          class="input"
          autocomplete="off"
          spellcheck="false"
          :placeholder="example"
          :aria-invalid="field === 'value'"
          :aria-describedby="error ? errorId : undefined"
        />
      </div>
    </div>
    <p v-if="error" :id="errorId" class="alert" role="alert">
      {{ describeError(error, 'The process matcher could not be saved.') }}
    </p>
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">
        <CheckIcon v-if="matcher" class="icon" />
        <PlusIcon v-else class="icon" />
        {{ matcher ? 'Save matcher' : 'Add matcher' }}
      </button>
      <button v-if="matcher" type="button" class="btn btn--quiet" @click="emit('cancel')">
        <XIcon class="icon" />
        Cancel
      </button>
    </div>
  </form>
</template>
