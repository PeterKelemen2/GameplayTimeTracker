<script setup lang="ts">
// The four fields of a new account: email, username, password and its confirmation. The setup page and the
// registration form use them.
import TextField from './TextField.vue'

defineProps<{ errors: Record<string, string> }>()
const email = defineModel<string>('email', { required: true })
const username = defineModel<string>('username', { required: true })
const password = defineModel<string>('password', { required: true })
const confirm = defineModel<string>('confirm', { required: true })
</script>

<template>
  <TextField
    v-model="email"
    type="email"
    label="Email"
    autocomplete="email"
    hint="You sign in with your email."
    :error="errors.email"
  />
  <TextField
    v-model="username"
    label="Username"
    autocomplete="nickname"
    hint="3 to 32 characters: A to Z, a to z, 0 to 9, _, - and . only."
    :error="errors.username"
  />
  <TextField
    v-model="password"
    type="password"
    label="Password"
    autocomplete="new-password"
    hint="At least 12 characters."
    :error="errors.password"
  />
  <TextField
    v-model="confirm"
    type="password"
    label="Confirm password"
    autocomplete="new-password"
    :error="errors.confirm"
  />
</template>
