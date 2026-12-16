<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import PlusIcon from '@gtt/ui/icons/plus.svg?component'
import XIcon from '@gtt/ui/icons/x.svg?component'
import { computed, ref, useId } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap, type IpcError } from '../ipc'
import type { LaunchConfig, LaunchKind } from '../models'
import { isWindows } from '../platform'
import { describeError, invalidField } from './errors'

const props = defineProps<{ gameId: string; config?: LaunchConfig }>()
const emit = defineEmits<{ done: []; cancel: [] }>()

const ids = {
  name: useId(),
  kind: useId(),
  target: useId(),
  args: useId(),
  dir: useId(),
  error: useId(),
}

const name = ref(props.config?.name ?? '')
const kind = ref<LaunchKind>(props.config?.kind ?? 'executable')
const target = ref(props.config?.target ?? '')
const args = ref(props.config?.launch_arguments ?? '')
const workingDirectory = ref(props.config?.working_directory ?? '')
const busy = ref(false)
const error = ref<IpcError | null>(null)

const isExecutable = computed(() => kind.value === 'executable')
const field = computed(() => invalidField(error.value))
const targetExample = computed(() => {
  if (!isExecutable.value) return 'steam://rungameid/12345'
  return isWindows() ? 'C:\\Games\\Game\\Game.exe' : '/home/me/Games/Game/Game'
})

/** What to clear and what to keep: an empty text clears an optional field in a patch. */
function patchOf(config: LaunchConfig) {
  const patch: {
    name?: string
    kind?: LaunchKind
    target?: string
    launch_arguments?: string
    working_directory?: string
  } = {}
  if (name.value !== config.name) patch.name = name.value
  if (kind.value !== config.kind) patch.kind = kind.value
  if (target.value !== config.target) patch.target = target.value
  // A URI takes no arguments and no folder, so they are cleared when the kind changes to it.
  const newArgs = isExecutable.value ? args.value : ''
  const newDir = isExecutable.value ? workingDirectory.value : ''
  if (newArgs !== (config.launch_arguments ?? '')) patch.launch_arguments = newArgs
  if (newDir !== (config.working_directory ?? '')) patch.working_directory = newDir
  return patch
}

async function submit(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    if (props.config === undefined) {
      await unwrap(
        commands.launchConfigsCreate(props.gameId, {
          name: name.value,
          kind: kind.value,
          target: target.value,
          launch_arguments: isExecutable.value && args.value.trim() !== '' ? args.value : null,
          working_directory:
            isExecutable.value && workingDirectory.value.trim() !== ''
              ? workingDirectory.value
              : null,
        }),
      )
      name.value = target.value = args.value = workingDirectory.value = '' // Ready for the next one.
    } else {
      const patch = patchOf(props.config)
      if (Object.keys(patch).length > 0)
        await unwrap(commands.launchConfigsUpdate(props.config.id, patch))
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
  <form class="form" @submit.prevent="submit" @keydown.esc="config && emit('cancel')">
    <div class="form-row">
      <div class="field">
        <label class="field__label" :for="ids.name">Name</label>
        <input
          :id="ids.name"
          v-model="name"
          class="input"
          autocomplete="off"
          placeholder="Default"
          :aria-invalid="field === 'name'"
        />
      </div>
      <div class="field">
        <label class="field__label" :for="ids.kind">Starts</label>
        <select :id="ids.kind" v-model="kind" class="select" :aria-invalid="field === 'kind'">
          <option value="executable">A program</option>
          <option value="uri">A link (URI)</option>
        </select>
      </div>
    </div>

    <div class="field">
      <label class="field__label" :for="ids.target">
        {{ isExecutable ? 'Program path' : 'URI' }}
      </label>
      <input
        :id="ids.target"
        v-model="target"
        class="input"
        autocomplete="off"
        spellcheck="false"
        :placeholder="targetExample"
        :aria-invalid="field === 'target'"
      />
      <p class="field__hint">
        <template v-if="isExecutable">The full path of the program that starts the game.</template>
        <template v-else>
          A link that a game launcher opens, such as <code>steam://rungameid/12345</code>. Tracking
          still depends on the process matchers.
        </template>
      </p>
    </div>

    <template v-if="isExecutable">
      <div class="field">
        <label class="field__label" :for="ids.args">Arguments (optional)</label>
        <input
          :id="ids.args"
          v-model="args"
          class="input"
          autocomplete="off"
          spellcheck="false"
          :aria-invalid="field === 'launch_arguments'"
        />
      </div>
      <div class="field">
        <label class="field__label" :for="ids.dir">Working directory (optional)</label>
        <input
          :id="ids.dir"
          v-model="workingDirectory"
          class="input"
          autocomplete="off"
          spellcheck="false"
          :aria-invalid="field === 'working_directory'"
          :aria-describedby="error ? ids.error : undefined"
        />
        <p class="field__hint">Leave it empty to start the program in its own folder.</p>
      </div>
    </template>

    <p v-if="error" :id="ids.error" class="alert" role="alert">
      {{ describeError(error, 'The launch config could not be saved.') }}
    </p>
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">
        <CheckIcon v-if="config" class="icon" />
        <PlusIcon v-else class="icon" />
        {{ config ? 'Save launch config' : 'Add launch config' }}
      </button>
      <button v-if="config" type="button" class="btn btn--quiet" @click="emit('cancel')">
        <XIcon class="icon" />
        Cancel
      </button>
    </div>
  </form>
</template>
