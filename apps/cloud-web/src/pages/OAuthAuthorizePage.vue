<script setup lang="ts">
// The consent page of desktop pairing (`/oauth/authorize`, ADR 0043, ADR 0048). The desktop opens it with the
// authorize query. The page reads the query once and removes it from the address. A visitor who is not logged in (or
// must change the password first) leaves the request in `sessionStorage` and comes back after the login. The decision
// goes to `POST /api/v1/oauth/authorize`; the page then goes to the `redirect_to` that the server built, after it
// checked that the address starts with the `redirect_uri` that it sent. A malformed request shows an error, no
// buttons, and never redirects (RFC 6749 §4.1.2.1). The server checks every field again.
import { useRouter } from '@gtt/ui/router'
import { computed, ref } from 'vue'
import type { AuthorizeDecision } from '../api/bindings'
import { authorize } from '../api/endpoints'
import PageHeading from '../components/PageHeading.vue'
import StatusMessage from '../components/StatusMessage.vue'
import TextField from '../components/TextField.vue'
import { useForm } from '../composables/useForm'
import { fieldMessage } from '../messages'
import {
  checkDeviceName,
  clearPending,
  isExpectedRedirect,
  leave,
  redirectPort,
  savePending,
  takeAuthorizeRequest,
} from '../oauth'
import type { routes } from '../routes'
import { sessionState } from '../stores/session'

const router = useRouter<typeof routes>()
const INVALID =
  'This connection request is not valid. Start the connection again from GameplayTimeTracker.'

const { query } = takeAuthorizeRequest()
const user = sessionState.user
type Phase = 'invalid' | 'away' | 'consent' | 'done'
const phase = ref<Phase>('consent')
const message = ref<string | null>(null)

if (query === null) {
  clearPending()
  phase.value = 'invalid'
} else {
  // Kept until the decision is made: a reload, a login or a forced password change comes back to it.
  savePending(query)
  if (user === null) {
    phase.value = 'away'
    router.replace('login').catch(router.onError)
  } else if (user.must_change_password) {
    phase.value = 'away'
    router.replace('changePassword').catch(router.onError)
  }
}

const deviceName = ref(query?.device_name.trim() ?? '')
const port = query ? redirectPort(query.redirect_uri) : null
const shownName = computed(() => deviceName.value.trim() || 'this device')
const { formRef, busy, errors, formError, lastError, invalid, submit } = useForm(['device_name'])

/** The protocol fields: an error on one of them means the request itself is bad. */
const PROTOCOL_FIELDS = [
  'client_id',
  'redirect_uri',
  'code_challenge',
  'code_challenge_method',
  'state',
]

async function decide(decision: AuthorizeDecision): Promise<void> {
  if (query === null || phase.value !== 'consent' || busy.value) return
  let name = deviceName.value.trim()
  if (decision === 'approve') {
    const checked = checkDeviceName(deviceName.value)
    if ('problem' in checked) {
      invalid({ device_name: fieldMessage('device_name', checked.problem) })
      return
    }
    name = checked.name
  }
  // An object: TypeScript does not see an assignment inside the callback.
  const answered: { redirectTo: string | null } = { redirectTo: null }
  const sent = await submit(async () => {
    const answer = await authorize({
      client_id: query.client_id,
      redirect_uri: query.redirect_uri,
      code_challenge: query.code_challenge,
      code_challenge_method: query.code_challenge_method,
      state: query.state,
      device_name: name,
      decision,
    })
    answered.redirectTo = typeof answer?.redirect_to === 'string' ? answer.redirect_to : null
  })
  if (!sent) {
    const details = lastError.value?.details
    if (details && PROTOCOL_FIELDS.some((field) => field in details)) {
      clearPending()
      phase.value = 'invalid'
    }
    // A pending password change: the client's handler opens the change-password page, and the request stays stored.
    return
  }
  clearPending()
  phase.value = 'done'
  const redirectTo = answered.redirectTo
  if (redirectTo === null || !isExpectedRedirect(redirectTo, query.redirect_uri)) {
    message.value = null
    formError.value =
      'The server answered with an unexpected address, so this page did not open it. Start the connection again from GameplayTimeTracker.'
    return
  }
  message.value =
    decision === 'approve'
      ? 'The device is connected. You can close this tab and return to GameplayTimeTracker.'
      : 'The connection was denied. You can close this tab and return to GameplayTimeTracker.'
  leave.to(redirectTo)
}
</script>

<template>
  <section class="page page--narrow">
    <template v-if="phase === 'invalid'">
      <PageHeading>Connect a device</PageHeading>
      <p class="alert" role="alert">{{ INVALID }}</p>
    </template>
    <template v-else-if="phase === 'consent' || phase === 'done'">
      <PageHeading>Connect {{ shownName }}?</PageHeading>
      <template v-if="phase === 'consent'">
        <p>
          GameplayTimeTracker on this computer asks to connect to the account
          <strong>{{ user?.username }}</strong>. It will sync your games and play sessions to this
          server, and later your save backups.
        </p>
        <p class="muted">
          After your answer, this page sends you back to the app on this computer (local port
          {{ port }}).
        </p>
        <form ref="formRef" class="form" novalidate @submit.prevent="decide('approve')">
          <TextField
            v-model="deviceName"
            label="Device name"
            autocomplete="off"
            hint="The name of this computer in your device list. 1 to 64 characters."
            :error="errors.device_name"
          />
          <p v-if="formError" class="alert" role="alert">{{ formError }}</p>
          <div class="form-actions">
            <button type="submit" class="btn" :disabled="busy">Approve</button>
            <button type="button" class="btn btn--quiet" :disabled="busy" @click="decide('deny')">
              Deny
            </button>
          </div>
        </form>
      </template>
      <p v-else-if="formError" class="alert" role="alert">{{ formError }}</p>
      <StatusMessage :message="message" />
    </template>
  </section>
</template>
