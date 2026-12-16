import { defineRoutes, type TypedRouterLink } from '@gtt/ui/router'
import GameView from './game/GameView.vue'
import LibraryView from './library/LibraryView.vue'
import SettingsView from './settings/SettingsView.vue'
import StatsView from './stats/StatsView.vue'

export const routes = defineRoutes({
  library: { path: '/', component: LibraryView },
  game: { path: '/games/:id', component: GameView },
  settings: { path: '/settings', component: SettingsView },
  stats: { path: '/stats', component: StatsView },
})

// Types the `<RouterLink to params>` of every template against this route table.
declare module 'vue' {
  interface GlobalComponents {
    RouterLink: TypedRouterLink<typeof routes>
  }
}
