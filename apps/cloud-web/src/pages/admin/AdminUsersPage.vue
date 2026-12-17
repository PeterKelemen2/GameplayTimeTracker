<script setup lang="ts">
// Admin: users. List, create (with a temporary password), and the actions of each row (`UserRow`). The server
// decides each of them, and its answers show in plain words, such as the last-admin rule (`users.last_admin`).
import { computed, onMounted, ref } from 'vue'
import type { AdminUser, RoleInfo } from '../../api/bindings'
import { isApiError } from '../../api/client'
import { createUser, listRoles, listUsers } from '../../api/endpoints'
import AdminNav from '../../components/AdminNav.vue'
import FormField from '../../components/FormField.vue'
import PageHeading from '../../components/PageHeading.vue'
import StatusMessage from '../../components/StatusMessage.vue'
import TextField from '../../components/TextField.vue'
import UserRow from '../../components/UserRow.vue'
import { useForm } from '../../composables/useForm'
import { describeError, fieldMessage } from '../../messages'
import { sessionState } from '../../stores/session'
import { passwordProblem } from '../../validation'

const users = ref<AdminUser[] | null>(null)
const roles = ref<RoleInfo[]>([])
const loadError = ref<string | null>(null)
const status = ref<string | null>(null)

const roleNames = computed(() => roles.value.map((role) => role.name))

const { formRef, busy, errors, formError, invalid, submit } = useForm([
  'email',
  'username',
  'password',
  'role',
])
const email = ref('')
const username = ref('')
const password = ref('')
const role = ref('user')

async function load(): Promise<void> {
  try {
    ;[users.value, roles.value] = await Promise.all([listUsers(), listRoles()])
    loadError.value = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    loadError.value = describeError(thrown)
  }
}

function onUpdated(updated: AdminUser, message: string): void {
  users.value = (users.value ?? []).map((user) => (user.id === updated.id ? updated : user))
  status.value = message
}

async function onCreate(): Promise<void> {
  status.value = null
  const problem = passwordProblem(password.value)
  if (problem) {
    invalid({ password: fieldMessage('password', problem) })
    return
  }
  const created = await submit(async () => {
    const user = await createUser({
      email: email.value,
      username: username.value,
      password: password.value,
      role: role.value,
    })
    users.value = [...(users.value ?? []), user]
    status.value = `${user.username} was created. They must choose a new password at the first sign-in.`
  })
  if (created) email.value = username.value = password.value = ''
}

onMounted(load)
</script>

<template>
  <section class="page">
    <PageHeading>Users</PageHeading>
    <AdminNav />
    <p v-if="loadError" class="alert" role="alert">
      {{ loadError }} <button type="button" class="btn btn--quiet" @click="load">Try again</button>
    </p>
    <StatusMessage :message="status" />

    <section class="panel" aria-labelledby="create-user-title">
      <h2 id="create-user-title">Create a user</h2>
      <p class="muted">
        You choose a temporary password and pass it to the user outside the app. The user must
        choose a new password at the first sign-in.
      </p>
      <form ref="formRef" class="form" novalidate @submit.prevent="onCreate">
        <div class="form-row">
          <TextField
            v-model="email"
            type="email"
            label="Email"
            autocomplete="off"
            :error="errors.email"
          />
          <TextField
            v-model="username"
            label="Username"
            autocomplete="off"
            hint="3 to 32 characters: A to Z, a to z, 0 to 9, _, - and . only."
            :error="errors.username"
          />
        </div>
        <div class="form-row">
          <TextField
            v-model="password"
            type="password"
            label="Temporary password"
            autocomplete="new-password"
            hint="At least 12 characters."
            :error="errors.password"
          />
          <FormField v-slot="{ id, describedby, invalid: bad }" label="Role" :error="errors.role">
            <select
              :id="id"
              v-model="role"
              class="select"
              :aria-invalid="bad ? 'true' : undefined"
              :aria-describedby="describedby"
            >
              <option v-for="name in roleNames" :key="name" :value="name">{{ name }}</option>
            </select>
          </FormField>
        </div>
        <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
        <div class="form-actions">
          <button type="submit" class="btn" :disabled="busy">Create user</button>
        </div>
      </form>
    </section>

    <section class="panel" aria-labelledby="users-title">
      <h2 id="users-title">All users</h2>
      <p v-if="users === null && !loadError" class="muted">Loading…</p>
      <ul v-if="users" class="rows">
        <UserRow
          v-for="user in users"
          :key="user.id"
          :user="user"
          :role-names="roleNames"
          :self="user.id === sessionState.user?.id"
          @updated="onUpdated"
        />
      </ul>
    </section>
  </section>
</template>
