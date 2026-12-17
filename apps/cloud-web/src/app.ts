// Puts the router, the guard and the API handlers together. `main.ts` and the tests both start from here.
import { createRouter, type RouterHistory } from '@gtt/ui/router'
import { api } from './api/endpoints'
import { installGuard } from './guard'
import { routes } from './routes'
import { clearSession, requirePasswordChange } from './stores/session'

export function createCloudRouter(history: RouterHistory) {
  const router = createRouter({ routes, history, notFound: 'notFound' })
  installGuard(router)
  api.setHandlers({
    // The session is gone: forget the user and show the login page.
    onUnauthenticated() {
      clearSession()
      router.replace('login').catch(router.onError)
    },
    // The user must choose a new password before any other call works.
    onPasswordChangeRequired() {
      requirePasswordChange()
      router.replace('changePassword').catch(router.onError)
    },
  })
  return router
}
