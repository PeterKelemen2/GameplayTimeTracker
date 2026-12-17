// oxlint-disable-next-line import/no-unassigned-import -- global styles
import '@gtt/ui/theme/base.css'
import { createRouter, memoryHistory } from '@gtt/ui/router'
import { createApp } from 'vue'
import App from './App.vue'
import { installNavigationShortcuts } from './navigation'
import { routes } from './routes'
import { startStores } from './stores'
// oxlint-disable-next-line import/no-unassigned-import -- global styles
import '@gtt/ui/styles/components.css'
// oxlint-disable-next-line import/no-unassigned-import -- global styles
import './styles/app.css'
import { startTheme } from './theme'

const router = createRouter({ routes, history: memoryHistory() })

startTheme() // The default theme at once; again when the setting `ui.reduced_motion` loads or changes.
installNavigationShortcuts(router)
createApp(App).use(router).mount('#app')
void startStores() // The views show their own loading and error states.
