<script setup lang="ts">
import ArrowLeftIcon from '@gtt/ui/icons/arrow-left.svg?component'
import { useRoute } from '@gtt/ui/router'
import { computed } from 'vue'
import GameCloudLine from '../cloud/GameCloudLine.vue'
import BackupSection from '../backups/BackupSection.vue'
import type { routes } from '../routes'
import AssetSection from './AssetSection.vue'
import GameHeader from './GameHeader.vue'
import LaunchConfigSection from './LaunchConfigSection.vue'
import MatcherSection from './MatcherSection.vue'
import SessionSection from './SessionSection.vue'
import { useGameDetail } from './useGameDetail'

const route = useRoute<typeof routes>()
const id = computed(() => (route.name === 'game' ? route.params.id : ''))
const detail = useGameDetail(() => id.value)
</script>

<template>
  <main class="page">
    <RouterLink class="back-link" to="library">
      <ArrowLeftIcon class="icon" />
      Library
    </RouterLink>

    <p v-if="detail.state.status === 'loading'" class="muted">Loading the game…</p>
    <section v-else-if="detail.state.status === 'missing'" class="panel">
      <h1>Game not found</h1>
      <p>This game does not exist any more. It may have been deleted.</p>
    </section>
    <p v-else-if="detail.state.game === null" class="alert" role="alert">
      The game could not be loaded. {{ detail.state.error?.message }}
      <button type="button" class="btn btn--quiet" @click="detail.reload">Try again</button>
    </p>
    <template v-else>
      <GameHeader :key="detail.state.game.id" :game="detail.state.game" @changed="detail.reload" />
      <AssetSection
        :key="`assets-${detail.state.game.id}`"
        :game="detail.state.game"
        @changed="detail.reload"
      />
      <SessionSection :key="`sessions-${detail.state.game.id}`" :game-id="detail.state.game.id" />
      <BackupSection :key="`backups-${detail.state.game.id}`" :game-id="detail.state.game.id" />
      <GameCloudLine
        :key="`cloud-${detail.state.game.id}`"
        :game-id="detail.state.game.id"
        :game-name="detail.state.game.name"
      />
      <MatcherSection
        :key="`matchers-${detail.state.game.id}`"
        :game-id="detail.state.game.id"
        :matchers="detail.state.game.matchers"
        :no-folder-reason="detail.state.game.no_folder_reason"
        @changed="detail.reload"
      />
      <LaunchConfigSection
        :key="`configs-${detail.state.game.id}`"
        :game-id="detail.state.game.id"
        :configs="detail.state.game.launch_configs"
        @changed="detail.reload"
      />
    </template>
  </main>
</template>
