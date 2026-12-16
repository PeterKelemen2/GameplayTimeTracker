<script setup lang="ts">
import SettingToggle from './SettingToggle.vue'

// How a new game gets its icon and hero image (desktop.md § Assets). The SteamGridDB API key is the section above.
</script>

<template>
  <section class="panel" aria-labelledby="settings-assets">
    <h2 id="settings-assets">Game images</h2>
    <SettingToggle
      setting-key="assets.prefer_sgdb"
      label="Prefer SteamGridDB images for new games"
      help="With an API key saved, a new game gets its icon and hero image from SteamGridDB first, and from its program only for what SteamGridDB does not have. Without this setting, the program's icon comes first and SteamGridDB fills in what is missing."
    />
  </section>
</template>
