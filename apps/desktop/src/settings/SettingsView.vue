<script setup lang="ts">
import ArrowLeftIcon from '@gtt/ui/icons/arrow-left.svg?component'
import AppearanceSection from './AppearanceSection.vue'
import GeneralSection from './GeneralSection.vue'
import LayoutSection from './LayoutSection.vue'
import SgdbKeySection from './SgdbKeySection.vue'
import AssetsSection from './AssetsSection.vue'
import BackupRootSection from './BackupRootSection.vue'
import DataSection from './DataSection.vue'
import StatsSection from './StatsSection.vue'
import UpdatesSection from './UpdatesSection.vue'
</script>

<!--
  The settings page. Each feature adds its own section component here, in this order: General, Appearance
  (themes), Layout, SteamGridDB, Game images, Stats, Data, Save backups, Updates. A section reads and writes settings through `useSettings()`.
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
    <LayoutSection />
    <SgdbKeySection />
    <AssetsSection />
    <StatsSection />
    <DataSection />
    <BackupRootSection />
    <UpdatesSection />
  </main>
</template>
