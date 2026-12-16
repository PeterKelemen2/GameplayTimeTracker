<script setup lang="ts">
import ArrowLeftIcon from '@gtt/ui/icons/arrow-left.svg?component'
import AppearanceSection from './AppearanceSection.vue'
import GeneralSection from './GeneralSection.vue'
import SgdbKeySection from './SgdbKeySection.vue'
</script>

<!--
  The settings page. Each feature adds its own section component here, in this order: General, Appearance
  (themes and layout), Images (SteamGridDB). A section reads and writes settings through `useSettings()`.
-->
<template>
  <main class="page">
    <RouterLink class="back-link" to="library">
      <ArrowLeftIcon class="icon" />
      Library
    </RouterLink>
    <h1>Settings</h1>
    <GeneralSection />
    <AppearanceSection />
    <SgdbKeySection />
  </main>
</template>
