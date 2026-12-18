import { defineRoutes, type TypedRouterLink } from '@gtt/ui/router'
import DevicesPage from './pages/DevicesPage.vue'
import GamePage from './pages/GamePage.vue'
import GamesPage from './pages/GamesPage.vue'
import ChangePasswordPage from './pages/ChangePasswordPage.vue'
import InvitePage from './pages/InvitePage.vue'
import LoginPage from './pages/LoginPage.vue'
import NotFoundPage from './pages/NotFoundPage.vue'
import OAuthAuthorizePage from './pages/OAuthAuthorizePage.vue'
import ProfilePage from './pages/ProfilePage.vue'
import RegisterPage from './pages/RegisterPage.vue'
import SessionsPage from './pages/SessionsPage.vue'
import SetupPage from './pages/SetupPage.vue'
import StatsPage from './pages/StatsPage.vue'

export const routes = defineRoutes({
  // The guard always redirects `/` to the games or to the login, so this page never shows.
  home: { path: '/', component: NotFoundPage },
  setup: { path: '/setup', component: SetupPage },
  login: { path: '/login', component: LoginPage },
  register: { path: '/register', component: RegisterPage },
  invite: { path: '/invite', component: InvitePage },
  changePassword: { path: '/change-password', component: ChangePasswordPage },
  games: { path: '/games', component: GamesPage },
  game: { path: '/games/:id', component: GamePage },
  sessions: { path: '/sessions', component: SessionsPage },
  stats: { path: '/stats', component: StatsPage },
  devices: { path: '/devices', component: DevicesPage },
  // The consent page of desktop pairing. It decides itself where a visitor who is not logged in goes (ADR 0043).
  oauthAuthorize: { path: '/oauth/authorize', component: OAuthAuthorizePage },
  profile: { path: '/profile', component: ProfilePage },
  adminUsers: { path: '/admin/users', component: () => import('./pages/admin/AdminUsersPage.vue') },
  adminInvites: {
    path: '/admin/invites',
    component: () => import('./pages/admin/AdminInvitesPage.vue'),
  },
  adminSettings: {
    path: '/admin/settings',
    component: () => import('./pages/admin/AdminSettingsPage.vue'),
  },
  notFound: { path: '/not-found', component: NotFoundPage },
})

/** The text for the browser tab, and so for a screen reader after each navigation. */
export const PAGE_TITLES: Record<keyof typeof routes, string> = {
  home: 'GTT Cloud',
  setup: 'Set up the server',
  login: 'Sign in',
  register: 'Create an account',
  invite: 'Accept an invite',
  changePassword: 'Choose a new password',
  games: 'Games',
  game: 'Game',
  sessions: 'Sessions',
  stats: 'Stats',
  devices: 'Devices',
  oauthAuthorize: 'Connect a device',
  profile: 'Profile',
  adminUsers: 'Users',
  adminInvites: 'Invites',
  adminSettings: 'Registration',
  notFound: 'Page not found',
}

// Types the `<RouterLink to>` of every template against this route table.
declare module 'vue' {
  interface GlobalComponents {
    RouterLink: TypedRouterLink<typeof routes>
  }
}
