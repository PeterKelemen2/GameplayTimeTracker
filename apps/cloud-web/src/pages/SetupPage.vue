<script setup lang="ts">
// Creates the first admin (`POST /api/v1/setup`). The server logs the link `/setup?token=…` at start. The token is
// read from the address once, removed from it at once, kept in memory only, and sent only in the POST body.
import { useRouter } from '@gtt/ui/router'
import { ref } from 'vue'
import { setup } from '../api/endpoints'
import NewAccountFields from '../components/NewAccountFields.vue'
import PageHeading from '../components/PageHeading.vue'
import TextField from '../components/TextField.vue'
import { takeTokenFromUrl } from '../composables/useUrlToken'
import { useForm } from '../composables/useForm'
import type { routes } from '../routes'
import { patchServerInfo } from '../stores/serverInfo'
import { setUser } from '../stores/session'
import { newPasswordErrors } from '../validation'

const router = useRouter<typeof routes>()
const token = ref(takeTokenFromUrl())
/** A page that is opened without the token (after a reload, the token is gone) asks for it. */
const askToken = token.value === ''
const email = ref('')
const username = ref('')
const password = ref('')
const confirm = ref('')
const { formRef, busy, errors, formError, lastError, invalid, submit } = useForm([
  'token',
  'email',
  'username',
  'password',
  'confirm',
])

async function onSubmit(): Promise<void> {
  const problems = newPasswordErrors({ password: password.value, confirm: confirm.value })
  if (Object.keys(problems).length > 0) {
    invalid(problems)
    return
  }
  const created = await submit(async () => {
    setUser(
      await setup({
        token: token.value,
        email: email.value,
        username: username.value,
        password: password.value,
      }),
    )
    // The server has a user now, so the guard stops sending visitors here.
    patchServerInfo({ setup_required: false })
  })
  if (created) {
    await router.push('profile')
  } else if (lastError.value?.code === 'setup.already_done') {
    patchServerInfo({ setup_required: false })
  }
}
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>Set up the server</PageHeading>
    <p>Create the first admin account. This page works until the first account exists.</p>
    <form ref="formRef" class="form" novalidate @submit.prevent="onSubmit">
      <TextField
        v-if="askToken"
        v-model="token"
        type="password"
        label="Setup token"
        autocomplete="off"
        hint="Paste the token from the setup link in the server log, the part after token=."
        :error="errors.token"
      />
      <NewAccountFields
        v-model:email="email"
        v-model:username="username"
        v-model:password="password"
        v-model:confirm="confirm"
        :errors="errors"
      />
      <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
      <p v-if="lastError?.code === 'setup.already_done'">
        <RouterLink to="login">Go to the sign-in page</RouterLink>
      </p>
      <div class="form-actions">
        <button type="submit" class="btn" :disabled="busy">Create the admin account</button>
      </div>
    </form>
  </section>
</template>
