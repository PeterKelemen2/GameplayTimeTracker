<script setup lang="ts">
// The password change, forced (after an admin set a temporary password) or by choice.
import { useRouter } from '@gtt/ui/router'
import ChangePasswordForm from '../components/ChangePasswordForm.vue'
import PageHeading from '../components/PageHeading.vue'
import { hasPending } from '../oauth'
import type { routes } from '../routes'
import { sessionState } from '../stores/session'

const router = useRouter<typeof routes>()
// Read once: the store clears the flag when the change works, and the page must still know why it was shown.
const wasForced = sessionState.user?.must_change_password === true

async function onChanged(): Promise<void> {
  // A desktop pairing that waited for the change goes on (ADR 0043).
  if (wasForced) await router.push(hasPending() ? 'oauthAuthorize' : 'profile')
}
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>{{ wasForced ? 'Choose a new password' : 'Change your password' }}</PageHeading>
    <p v-if="wasForced">
      An administrator set a temporary password for your account. Choose a new password that only
      you know before you go on.
    </p>
    <ChangePasswordForm :forced="wasForced" @changed="onChanged" />
  </section>
</template>
