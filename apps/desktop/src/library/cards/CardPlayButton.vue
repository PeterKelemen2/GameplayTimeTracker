<script setup lang="ts">
import PlayIcon from '@gtt/ui/icons/play.svg?component'

defineProps<{
  /** The game's name, so that each button of the list has its own accessible name. */
  name: string
  /** A launch is waiting for the core's answer. */
  busy: boolean
  /** The game runs already. */
  running: boolean
  /** The id of the message that tells why the last launch failed. */
  describedBy?: string | undefined
}>()
const emit = defineEmits<{ play: [] }>()
</script>

<template>
  <button
    type="button"
    class="btn btn--positive play"
    :disabled="busy || running"
    :aria-label="`Play ${name}`"
    :aria-describedby="describedBy"
    @click="emit('play')"
  >
    <PlayIcon class="icon" />
    Play
  </button>
</template>

<style scoped>
/* The cards stretch their link over the whole card; the button stays above it. */
.play {
  position: relative;
  z-index: 1;
}
</style>
