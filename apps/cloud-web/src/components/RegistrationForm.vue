<script setup lang="ts">
// Creates an account (`POST /api/v1/auth/register`), for open registration and for an invite. With `askToken` the
// form shows a field for an invite token that did not come with the address; the token is sent in the body only.
import { useRouter } from '@gtt/ui/router'
import { computed, ref } from 'vue'
import { register } from '../api/endpoints'
import { useForm } from '../composables/useForm'
import type { routes } from '../routes'
import { setUser } from '../stores/session'
import { newPasswordErrors } from '../validation'
import NewAccountFields from './NewAccountFields.vue'
import TextField from './TextField.vue'

defineProps<{ askToken?: boolean }>()
/** The invite token. Without one (`undefined`) the account is made by open registration. */
const token = defineModel<string | undefined>('token')
const tokenText = computed({
  get: () => token.value ?? '',
  set: (value: string) => {
    token.value = value
  },
})

const router = useRouter<typeof routes>()
const email = ref('')
const username = ref('')
const password = ref('')
const confirm = ref('')
const { formRef, busy, errors, formError, invalid, submit } = useForm([
  'invite_token',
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
      await register({
        email: email.value,
        username: username.value,
        password: password.value,
        ...(token.value ? { invite_token: token.value } : {}),
      }),
    )
  })
  if (created) await router.push('profile')
}
</script>

<template>
  <form ref="formRef" class="form" novalidate @submit.prevent="onSubmit">
    <TextField
      v-if="askToken"
      v-model="tokenText"
      type="password"
      label="Invite token"
      autocomplete="off"
      hint="Paste the token from your invite link, the part after token=."
      :error="errors.invite_token"
    />
    <NewAccountFields
      v-model:email="email"
      v-model:username="username"
      v-model:password="password"
      v-model:confirm="confirm"
      :errors="errors"
    />
    <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
    <div class="form-actions">
      <button type="submit" class="btn" :disabled="busy">Create account</button>
    </div>
  </form>
</template>
