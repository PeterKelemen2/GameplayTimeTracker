<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { assetUrl } from '../../assets'
import { DEFAULT_HERO } from '../../assets/defaults/hero'

const props = defineProps<{
  /** The absolute path of the stored hero (`hero_file`), or `null`. */
  file: string | null
  /** The side where the image fades into the card behind it. */
  fade: 'left' | 'bottom'
}>()

// A game without a hero file, or whose file does not load, shows the default hero (`assets/defaults/hero.ts`): the
// theme's card gradient, made of tokens. The cards draw no text over it, like over a stored hero.
const url = computed(() => assetUrl(props.file))
// An image that does not load (removed meanwhile, or not in the asset scope) leaves the default hero.
const failed = ref(false)
watch(url, () => (failed.value = false))
</script>

<!--
  Decoration only: the cards never draw text over the hero. An image has no known colors, so no pair of the contrast
  table could cover text on it. The cards keep their text beside or below the hero instead.
-->
<template>
  <span
    class="hero"
    :class="`hero--${fade}`"
    :style="{ '--hero-default': DEFAULT_HERO }"
    aria-hidden="true"
  >
    <img
      v-if="url && !failed"
      class="hero__image"
      :src="url"
      alt=""
      loading="lazy"
      decoding="async"
      @error="failed = true"
    />
  </span>
</template>

<style scoped>
/*
 * The fade is a mask, which reads only the alpha of its colors: `black` is no drawn color, so it needs no theme
 * token. The card's own gradient shows through where the mask is transparent.
 */
.hero {
  display: block;
  overflow: hidden;
  /* The default hero, behind the image. `--hero-default` is set from `DEFAULT_HERO`. */
  background: var(--hero-default);
}

.hero--left {
  mask-image: linear-gradient(to right, transparent, black 60%);
}

.hero--bottom {
  mask-image: linear-gradient(to bottom, black 35%, transparent);
}

.hero__image {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
}
</style>
