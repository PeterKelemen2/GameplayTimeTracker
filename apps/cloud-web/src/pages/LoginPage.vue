<script setup lang="ts">
// Email and password (`POST /api/v1/auth/login`). Every failure reads the same, so the page never says whether an
// email exists. A 429 shows the wait from `Retry-After`.
import { useRouter } from '@gtt/ui/router'
import { computed, ref } from 'vue'
import { login } from '../api/endpoints'
import PageHeading from '../components/PageHeading.vue'
import TextField from '../components/TextField.vue'
import { useForm } from '../composables/useForm'
import { hasPending } from '../oauth'
import type { routes } from '../routes'
import { serverInfoState } from '../stores/serverInfo'
import { setUser } from '../stores/session'

const router = useRouter<typeof routes>()
const email = ref('')
const password = ref('')
const { formRef, busy, formError, submit } = useForm([])
const mode = computed(() => serverInfoState.info?.registration_mode ?? 'closed')

async function onSubmit(): Promise<void> {
  const signedIn = await submit(async () => {
    setUser(await login({ email: email.value, password: password.value }))
  })
  if (!signedIn) return
  // A desktop pairing waits for this login: back to the consent page, which reads the request from
  // `sessionStorage` (never from an address). A user who must change the password is sent on by the guard or by the
  // consent page.
  await router.push(hasPending() ? 'oauthAuthorize' : 'profile')
}
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>Sign in</PageHeading>
    <form ref="formRef" class="form" novalidate @submit.prevent="onSubmit">
      <TextField v-model="email" type="email" label="Email" autocomplete="username" />
      <TextField
        v-model="password"
        type="password"
        label="Password"
        autocomplete="current-password"
      />
      <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
      <div class="form-actions">
        <button type="submit" class="btn" :disabled="busy">Sign in</button>
      </div>
    </form>
    <p v-if="mode === 'open'">No account yet? <RouterLink to="register">Create one</RouterLink>.</p>
    <p v-else-if="mode === 'invite'" class="muted">
      Registration needs an invite link. Ask an administrator for one.
    </p>
  </section>
</template>
