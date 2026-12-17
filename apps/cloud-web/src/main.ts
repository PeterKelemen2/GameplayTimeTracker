// oxlint-disable-next-line import/no-unassigned-import -- global styles
import '@gtt/ui/theme/base.css'
import { browserHistory } from '@gtt/ui/router'
import { createApp } from 'vue'
import App from './App.vue'
import { createCloudRouter } from './app'
// oxlint-disable-next-line import/no-unassigned-import -- global styles
import '@gtt/ui/styles/components.css'
// oxlint-disable-next-line import/no-unassigned-import -- global styles
import './styles/app.css'
import { startTheme } from './theme'

startTheme() // Before the first paint of the app: the page never shows without its colors.
createApp(App).use(createCloudRouter(browserHistory())).mount('#app')
