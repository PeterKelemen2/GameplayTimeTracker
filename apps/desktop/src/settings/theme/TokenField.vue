<script setup lang="ts">
import type { TokenSpec } from '@gtt/ui/theme'
import { useId } from 'vue'
import ColorField from './ColorField.vue'
import RangeField from './RangeField.vue'
import type { TokenValue } from './tokenValues'

// The control for one token, chosen by its kind. The editor renders one of these for every entry of TOKENS, so a
// token that is added to the list can be edited with no change here.

defineProps<{ token: TokenSpec; value: TokenValue }>()
const emit = defineEmits<{ update: [value: TokenValue] }>()

const checkId = useId()
</script>

<template>
  <ColorField
    v-if="token.kind === 'color'"
    :token="token"
    :model-value="String(value)"
    @update:model-value="emit('update', $event)"
  />
  <RangeField
    v-else-if="token.kind === 'px' || token.kind === 'number'"
    :token="token"
    :model-value="Number(value)"
    @update:model-value="emit('update', $event)"
  />
  <div v-else class="check">
    <input
      :id="checkId"
      type="checkbox"
      :checked="value === true"
      @change="emit('update', ($event.target as HTMLInputElement).checked)"
    />
    <label :for="checkId">{{ token.label }}</label>
  </div>
</template>

<style scoped>
.check {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  min-height: 2.5rem;
}
</style>
