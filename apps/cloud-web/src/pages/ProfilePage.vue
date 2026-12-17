<script setup lang="ts">
// The user's own account: who they are, the display name, the password and the active web sessions.
import { ref } from 'vue'
import ChangePasswordForm from '../components/ChangePasswordForm.vue'
import DisplayNameForm from '../components/DisplayNameForm.vue'
import PageHeading from '../components/PageHeading.vue'
import SessionList from '../components/SessionList.vue'
import { sessionState } from '../stores/session'

const sessions = ref<InstanceType<typeof SessionList> | null>(null)
</script>

<template>
  <section class="page">
    <PageHeading>Profile</PageHeading>

    <section v-if="sessionState.user" class="panel" aria-labelledby="account-title">
      <h2 id="account-title">Account</h2>
      <dl class="facts">
        <dt>Email</dt>
        <dd>{{ sessionState.user.email }}</dd>
        <dt>Username</dt>
        <dd>{{ sessionState.user.username }}</dd>
        <dt>Roles</dt>
        <dd>{{ sessionState.user.roles.join(', ') || 'none' }}</dd>
      </dl>
      <DisplayNameForm />
    </section>

    <section class="panel" aria-labelledby="password-title">
      <h2 id="password-title">Password</h2>
      <ChangePasswordForm :forced="false" @changed="sessions?.reload()" />
    </section>

    <SessionList ref="sessions" />
  </section>
</template>

<style scoped>
.facts {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 0.25rem 1rem;
  margin: 0;
}

.facts dt {
  color: var(--color-text-muted);
}

.facts dd {
  margin: 0;
  overflow-wrap: anywhere;
}
</style>
