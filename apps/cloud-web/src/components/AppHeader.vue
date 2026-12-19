<script setup lang="ts">
// The app name, the main navigation and the logout button. The links show what the user can do; the server decides.
import { useRouter } from '@gtt/ui/router'
import { computed, ref } from 'vue'
import { isApiError } from '../api/client'
import { logout } from '../api/endpoints'
import { describeError } from '../messages'
import { adminHome } from '../guard'
import { clearPending } from '../oauth'
import type { routes } from '../routes'
import { clearSession, sessionState } from '../stores/session'

const router = useRouter<typeof routes>()
const user = computed(() => sessionState.user)
const adminTarget = computed(() => adminHome(user.value))
const error = ref<string | null>(null)
const busy = ref(false)

async function logOut(): Promise<void> {
  if (busy.value) return
  busy.value = true
  error.value = null
  try {
    await logout()
  } catch (thrown) {
    // A 401 means the session was already gone, which is what the user wanted.
    if (!isApiError(thrown)) throw thrown
    if (thrown.code !== 'auth.unauthenticated') {
      error.value = describeError(thrown)
      busy.value = false
      return
    }
  }
  clearSession()
  // A pairing request that waited for this session must not wait for the next login (ADR 0043).
  clearPending()
  busy.value = false
  await router.replace('login')
}
</script>

<template>
  <header class="app-header">
    <RouterLink class="app-header__brand" to="home">GTT Cloud</RouterLink>
    <nav v-if="user && !user.must_change_password" class="app-header__nav" aria-label="Main">
      <RouterLink to="games">Games</RouterLink>
      <RouterLink to="sessions">Sessions</RouterLink>
      <RouterLink to="stats">Stats</RouterLink>
      <RouterLink to="devices">Devices</RouterLink>
      <RouterLink to="profile">Profile</RouterLink>
      <RouterLink v-if="adminTarget" :to="adminTarget">Admin</RouterLink>
    </nav>
    <div v-if="user" class="app-header__user">
      <span class="muted">{{ user.display_name || user.username }}</span>
      <button type="button" class="btn btn--quiet" :disabled="busy" @click="logOut">Log out</button>
    </div>
    <p v-if="error" class="alert app-header__error" role="alert">{{ error }}</p>
  </header>
</template>

<style scoped>
.app-header {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.75rem 1.5rem;
  padding: 0.75rem 1.5rem;
  border-bottom: 1px solid var(--color-border);
  background: var(--color-surface);
}

.app-header__brand {
  color: var(--color-text);
  font-size: 1.25rem;
  font-weight: 700;
  text-decoration: none;
}

.app-header__nav {
  display: flex;
  flex: 1;
  gap: 1rem;
}

.app-header__nav a[aria-current='page'] {
  color: var(--color-text);
  font-weight: 600;
}

.app-header__user {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  margin-left: auto;
}

.app-header__error {
  flex-basis: 100%;
}
</style>
