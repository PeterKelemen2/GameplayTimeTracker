<script setup lang="ts">
import CheckIcon from '@gtt/ui/icons/check.svg?component'
import { TOKEN_GROUPS, TOKENS, type TokenSpec } from '@gtt/ui/theme'
import { computed, nextTick, onMounted, ref, useId } from 'vue'
import type { ThemeProfile_Serialize as ThemeProfile } from '../../bindings'
import ContrastWarnings from './ContrastWarnings.vue'
import TokenField from './TokenField.vue'
import { readToken, type TokenValue } from './tokenValues'
import { useThemeEditor } from './useThemeEditor'

// The editor of a custom theme (desktop.md § Themes). It has one control for every entry of TOKENS, in the order of
// TOKEN_GROUPS, so a token that is added to the list can be edited with no change here. Edits show on the page at once
// and are saved shortly after the last one. While the editor is open, the page shows the draft, whichever theme is
// active; closing the editor shows the active theme again.

const props = defineProps<{ profile: ThemeProfile; name: string }>()
const emit = defineEmits<{ close: [] }>()

const { draft, state, failing, edit, revert, finish } = useThemeEditor(props.profile)
const headingId = useId()
const heading = ref<HTMLElement | null>(null)

const groups = TOKEN_GROUPS.map((group) => ({
  group,
  tokens: TOKENS.filter((token) => token.group === group) as readonly TokenSpec[],
})).filter(({ tokens }) => tokens.length > 0)

const status = computed(() => {
  if (state.error) return 'Not saved.'
  if (state.saving) return 'Saving…'
  return state.unsaved ? 'Saving soon…' : 'All changes are saved.'
})

function value(token: TokenSpec): TokenValue {
  return readToken(draft.value, token.path) ?? token.default
}

async function done(): Promise<void> {
  if (await finish()) emit('close')
}

onMounted(async () => {
  await nextTick()
  heading.value?.focus()
})
</script>

<template>
  <section class="panel editor" :aria-labelledby="headingId">
    <header class="editor__header">
      <h3 :id="headingId" ref="heading" tabindex="-1">Edit “{{ name }}”</h3>
      <div class="form-actions">
        <button type="button" class="btn btn--positive" @click="done">
          <CheckIcon class="icon" />
          Done
        </button>
        <button type="button" class="btn btn--quiet" @click="revert">Revert changes</button>
      </div>
    </header>
    <p class="muted">
      The page shows this theme while you edit, and changes are saved as you make them. Done shows
      the active theme again.
    </p>
    <p class="muted" role="status">{{ status }}</p>
    <p v-if="state.error" class="alert" role="alert">
      The changes could not be saved. {{ state.error.message }}
    </p>

    <ContrastWarnings :failures="failing" :theme="draft" />

    <fieldset v-for="{ group, tokens } in groups" :key="group" class="editor__group">
      <legend>{{ group }}</legend>
      <div class="editor__fields">
        <TokenField
          v-for="token in tokens"
          :key="token.path"
          :token="token"
          :value="value(token)"
          @update="edit(token.path, $event)"
        />
      </div>
    </fieldset>
  </section>
</template>

<style scoped>
.editor {
  background: var(--color-background);
}

.editor__header {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
}

.editor__group {
  margin: 0;
  padding: 0.75rem 1rem 1rem;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
}

.editor__group legend {
  padding: 0 0.5rem;
  font-weight: 600;
}

.editor__fields {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
  gap: 0.75rem 1.5rem;
}

h3 {
  margin: 0;
}
</style>
