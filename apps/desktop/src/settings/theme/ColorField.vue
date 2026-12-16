<script setup lang="ts">
import { formatHexColor, isHexColor, parseHexColor, type ColorToken } from '@gtt/ui/theme'
import { computed, ref, useId, watch } from 'vue'

// One color token: a text field (#RGB, #RRGGBB or #RRGGBBAA) and a color picker. The text is authoritative:
// `<input type="color">` has no alpha channel, so the picker sets the red, green and blue digits and keeps the alpha
// digits that the text has. Text that is not a color is shown as an error and never leaves this component.

const props = defineProps<{ token: ColorToken; modelValue: string }>()
const emit = defineEmits<{ 'update:modelValue': [value: string] }>()

const ids = { text: useId(), error: useId() }

const text = ref(props.modelValue)
// The last color this field showed or sent. The parent sends it back after an edit: that is no change to show.
let known = props.modelValue
const invalid = computed(() => !isHexColor(text.value))

watch(
  () => props.modelValue,
  (value) => {
    if (value === known) return
    known = value
    text.value = value
  },
)

function commit(value: string): void {
  known = value
  emit('update:modelValue', value)
}

function onText(event: Event): void {
  text.value = (event.target as HTMLInputElement).value
  if (isHexColor(text.value)) commit(text.value)
}

/** `#rrggbb` for the picker: its value must have six digits, and it cannot show the alpha. */
const swatch = computed(() => {
  const rgba = parseHexColor(isHexColor(text.value) ? text.value : known)
  return rgba === null ? '#000000' : formatHexColor({ ...rgba, a: 255 })
})

function onSwatch(event: Event): void {
  const rgb = (event.target as HTMLInputElement).value
  if (!/^#[0-9a-f]{6}$/i.test(rgb)) return
  const current = parseHexColor(isHexColor(text.value) ? text.value : known)
  // Keep the alpha digits of an 8-digit color.
  const alpha = current !== null && current.a !== 255 ? formatHexColor(current).slice(7) : ''
  text.value = `${rgb.toLowerCase()}${alpha}`
  commit(text.value)
}
</script>

<template>
  <div class="field">
    <label class="field__label" :for="ids.text">{{ token.label }}</label>
    <div class="color">
      <input
        :id="ids.text"
        :value="text"
        type="text"
        class="input color__text"
        maxlength="9"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        :aria-invalid="invalid"
        :aria-describedby="invalid ? ids.error : undefined"
        @input="onText"
      />
      <input
        type="color"
        class="color__swatch"
        :value="swatch"
        :aria-label="`${token.label}: choose a color`"
        @input="onSwatch"
      />
    </div>
    <p v-if="invalid" :id="ids.error" class="field__error" role="alert">
      Not saved. Use #RGB, #RRGGBB or #RRGGBBAA, for example #1E2030.
    </p>
  </div>
</template>

<style scoped>
.color {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}

.color__text {
  flex: 1;
  min-width: 0;
  font-family: ui-monospace, monospace;
}

.color__swatch {
  flex: none;
  width: 2.5rem;
  height: 2.5rem;
  padding: 0.125rem;
  border: 1px solid var(--color-text-muted);
  border-radius: var(--radius-sm);
  background: var(--color-background);
  cursor: pointer;
}

.field__error {
  font-size: 0.875rem;
  color: var(--color-text);
  border-left: 4px solid var(--color-button-negative);
  padding-left: 0.5rem;
}
</style>
