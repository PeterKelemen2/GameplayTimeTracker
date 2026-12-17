<script setup lang="ts">
// One user in the admin list, with the actions on that user: set the role, disable or enable, reset the password.
// The server decides each one; its error shows in the row, in plain words.
import { nextTick, ref, watch } from 'vue'
import type { AdminUser } from '../api/bindings'
import { isApiError } from '../api/client'
import { resetPassword, setRoles, updateUser } from '../api/endpoints'
import { formatDateTime } from '../format'
import { describeError } from '../messages'
import ResetPasswordForm from './ResetPasswordForm.vue'

const props = defineProps<{
  user: AdminUser
  /** The roles that a user can get. */
  roleNames: readonly string[]
  /** The row of the logged-in admin, who cannot disable their own account. */
  self: boolean
}>()
const emit = defineEmits<{ updated: [user: AdminUser, message: string] }>()

const NO_ROLE = ''
const currentRole = (): string => (props.user.roles.length === 1 ? props.user.roles[0]! : NO_ROLE)

const busy = ref(false)
const error = ref<string | null>(null)
const draftRole = ref(currentRole())
const resetting = ref(false)
const resetButton = ref<HTMLButtonElement | null>(null)

// A new answer from the server (a saved role) replaces the draft.
watch(
  () => props.user.roles,
  () => (draftRole.value = currentRole()),
)

async function act(task: () => Promise<[AdminUser, string]>): Promise<boolean> {
  if (busy.value) return false
  busy.value = true
  error.value = null
  try {
    emit('updated', ...(await task()))
    return true
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
    return false
  } finally {
    busy.value = false
  }
}

const toggleActive = () =>
  act(async () => {
    const updated = await updateUser(props.user.id, { is_active: !props.user.is_active })
    return [
      updated,
      updated.is_active
        ? `${updated.username} was enabled.`
        : `${updated.username} was disabled and signed out.`,
    ]
  })

const saveRole = () =>
  act(async () => {
    const updated = await setRoles(props.user.id, { roles: [draftRole.value] })
    return [updated, `${updated.username} now has the role ${draftRole.value}.`]
  })

async function closeReset(): Promise<void> {
  resetting.value = false
  await nextTick()
  resetButton.value?.focus()
}

async function submitReset(password: string): Promise<void> {
  const done = await act(async () => {
    await resetPassword(props.user.id, { temporary_password: password })
    return [
      { ...props.user, must_change_password: true },
      `${props.user.username} has a temporary password. They must choose a new one at the next sign-in, and their sessions were signed out.`,
    ]
  })
  if (done) await closeReset()
}
</script>

<template>
  <li class="row user">
    <div class="user__header">
      <span class="user__name">{{ user.username }}</span>
      <span v-if="self" class="tag">You</span>
      <span v-if="!user.is_active" class="tag">Disabled</span>
      <span v-if="user.must_change_password" class="tag">Must change password</span>
    </div>
    <div class="muted user__meta">
      {{ user.email }}
      <template v-if="user.display_name"> · {{ user.display_name }}</template>
      · Created {{ formatDateTime(user.created_at) }}
    </div>
    <div class="user__actions">
      <label :for="`role-${user.id}`" class="visually-hidden">Role of {{ user.username }}</label>
      <select :id="`role-${user.id}`" v-model="draftRole" class="select" :disabled="busy">
        <option v-if="currentRole() === NO_ROLE" :value="NO_ROLE" disabled>
          {{ user.roles.length === 0 ? 'No role' : 'Several roles' }}
        </option>
        <option v-for="name in roleNames" :key="name" :value="name">{{ name }}</option>
      </select>
      <button
        type="button"
        class="btn btn--quiet"
        :disabled="busy || draftRole === currentRole()"
        :aria-label="`Set the role of ${user.username}`"
        @click="saveRole"
      >
        Set role
      </button>
      <button
        v-if="!self"
        type="button"
        class="btn btn--quiet"
        :disabled="busy"
        :aria-label="`${user.is_active ? 'Disable' : 'Enable'} ${user.username}`"
        @click="toggleActive"
      >
        {{ user.is_active ? 'Disable' : 'Enable' }}
      </button>
      <button
        ref="resetButton"
        type="button"
        class="btn btn--quiet"
        :disabled="busy"
        :aria-label="`Reset the password of ${user.username}`"
        @click="resetting = true"
      >
        Reset password
      </button>
    </div>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <ResetPasswordForm
      v-if="resetting"
      :username="user.username"
      :busy="busy"
      @submit="submitReset"
      @cancel="closeReset"
    />
  </li>
</template>

<style scoped>
.user {
  flex-direction: column;
  align-items: stretch;
}

.user__header {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}

.user__name {
  font-weight: 600;
}

.user__meta {
  overflow-wrap: anywhere;
}

.user__actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
</style>
