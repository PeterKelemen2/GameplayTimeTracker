<script setup lang="ts">
// Admin: invites. Create one (a role and a lifetime), list them, and revoke an unused one. The server returns the
// token only when it creates the invite, so the full link shows once, from `location.origin` and the `path` of the
// answer. The list never has a token.
import { computed, nextTick, onMounted, ref } from 'vue'
import type { InviteInfo, RoleInfo } from '../../api/bindings'
import { isApiError } from '../../api/client'
import { createInvite, listInvites, listRoles, revokeInvite } from '../../api/endpoints'
import AdminNav from '../../components/AdminNav.vue'
import FormField from '../../components/FormField.vue'
import InviteLink from '../../components/InviteLink.vue'
import PageHeading from '../../components/PageHeading.vue'
import StatusMessage from '../../components/StatusMessage.vue'
import { useForm } from '../../composables/useForm'
import { formatDateTime } from '../../format'
import { describeError } from '../../messages'

const LIFETIMES = [
  { hours: 1, label: '1 hour' },
  { hours: 24, label: '1 day' },
  { hours: 168, label: '7 days' },
  { hours: 336, label: '14 days' },
  { hours: 720, label: '30 days' },
] as const
const STATUS_LABELS = { active: 'Active', used: 'Used', expired: 'Expired' } as const

const invites = ref<InviteInfo[] | null>(null)
const roles = ref<RoleInfo[]>([])
const loadError = ref<string | null>(null)
const status = ref<string | null>(null)
const rowError = ref<string | null>(null)
const busyId = ref<string | null>(null)
/** The link of the invite that was just created. It is not kept anywhere else. */
const newLink = ref<string | null>(null)
const heading = ref<HTMLElement | null>(null)

const roleNames = computed(() => roles.value.map((role) => role.name))
const role = ref('user')
const hours = ref(168)
const { formRef, busy, errors, formError, submit } = useForm(['role', 'expires_in_hours'])

async function load(): Promise<void> {
  try {
    ;[invites.value, roles.value] = await Promise.all([listInvites(), listRoles()])
    loadError.value = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    loadError.value = describeError(thrown)
  }
}

async function onCreate(): Promise<void> {
  status.value = null
  newLink.value = null
  const created = await submit(async () => {
    const invite = await createInvite({ role: role.value, expires_in_hours: hours.value })
    newLink.value = window.location.origin + invite.path
    await load()
  })
  if (created) status.value = 'The invite was created.'
}

async function closeLink(): Promise<void> {
  newLink.value = null
  // The Done button is gone, so the focus moves to the heading of the list.
  await nextTick()
  heading.value?.focus()
}

async function revoke(invite: InviteInfo): Promise<void> {
  if (busyId.value !== null) return
  busyId.value = invite.id
  rowError.value = status.value = null
  try {
    await revokeInvite(invite.id)
    status.value = 'The invite was revoked.'
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    // `not_found`: it was used or removed already. The list shows the truth.
    if (thrown.code !== 'not_found') rowError.value = describeError(thrown)
  }
  busyId.value = null
  await load()
  // The Revoke button is gone, so the focus moves to the heading of the list.
  await nextTick()
  heading.value?.focus()
}

onMounted(load)
</script>

<template>
  <section class="page">
    <PageHeading>Invites</PageHeading>
    <AdminNav />
    <p v-if="loadError" class="alert" role="alert">
      {{ loadError }} <button type="button" class="btn btn--quiet" @click="load">Try again</button>
    </p>

    <section class="panel" aria-labelledby="create-invite-title">
      <h2 id="create-invite-title">Create an invite</h2>
      <p class="muted">
        An invite is a single-use link. Whoever opens it can create one account with the role you
        choose. Registration must be set to <em>invite</em> or <em>open</em> for the link to work.
      </p>
      <form ref="formRef" class="form" novalidate @submit.prevent="onCreate">
        <div class="form-row">
          <FormField v-slot="{ id, describedby, invalid }" label="Role" :error="errors.role">
            <select
              :id="id"
              v-model="role"
              class="select"
              :aria-invalid="invalid ? 'true' : undefined"
              :aria-describedby="describedby"
            >
              <option v-for="name in roleNames" :key="name" :value="name">{{ name }}</option>
            </select>
          </FormField>
          <FormField
            v-slot="{ id, describedby, invalid }"
            label="Valid for"
            :error="errors.expires_in_hours"
          >
            <select
              :id="id"
              v-model="hours"
              class="select"
              :aria-invalid="invalid ? 'true' : undefined"
              :aria-describedby="describedby"
            >
              <option v-for="lifetime in LIFETIMES" :key="lifetime.hours" :value="lifetime.hours">
                {{ lifetime.label }}
              </option>
            </select>
          </FormField>
        </div>
        <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
        <div class="form-actions">
          <button type="submit" class="btn" :disabled="busy">Create invite</button>
        </div>
      </form>
    </section>

    <InviteLink v-if="newLink" :link="newLink" @done="closeLink" />

    <section class="panel" aria-labelledby="invites-title">
      <h2 id="invites-title" ref="heading" tabindex="-1">All invites</h2>
      <StatusMessage :message="status" />
      <p v-if="rowError" class="alert" role="alert">{{ rowError }}</p>
      <p v-if="invites === null && !loadError" class="muted">Loading…</p>
      <p v-else-if="invites?.length === 0" class="muted">There are no invites.</p>
      <ul v-if="invites" class="rows">
        <li v-for="invite in invites" :key="invite.id" class="row">
          <div class="row__main">
            <span>
              <span class="tag">{{ STATUS_LABELS[invite.status] }}</span>
              Role: {{ invite.role }}
            </span>
            <span class="muted">
              Created {{ formatDateTime(invite.created_at) }} by {{ invite.created_by.username }} ·
              {{ invite.status === 'expired' ? 'Expired' : 'Expires' }}
              {{ formatDateTime(invite.expires_at) }}
              <template v-if="invite.used_at">
                · Used {{ formatDateTime(invite.used_at) }}
                <template v-if="invite.used_by">by {{ invite.used_by.username }}</template>
              </template>
            </span>
          </div>
          <button
            v-if="invite.status !== 'used'"
            type="button"
            class="btn btn--quiet"
            :disabled="busyId !== null"
            :aria-label="`Revoke the invite created ${formatDateTime(invite.created_at)}`"
            @click="revoke(invite)"
          >
            Revoke
          </button>
        </li>
      </ul>
    </section>
  </section>
</template>
