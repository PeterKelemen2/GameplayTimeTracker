<script setup lang="ts">
// Open registration. In `invite` mode a visitor needs an invite link (the invite page), and in `closed` mode only
// admins create accounts, so the page says so instead of showing a form that the server would refuse.
import { computed } from 'vue'
import PageHeading from '../components/PageHeading.vue'
import RegistrationForm from '../components/RegistrationForm.vue'
import { serverInfoState } from '../stores/serverInfo'

const mode = computed(() => serverInfoState.info?.registration_mode ?? 'closed')
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>Create an account</PageHeading>
    <RegistrationForm v-if="mode === 'open'" />
    <p v-else-if="mode === 'invite'">
      Registration on this server needs an invite link. Ask an administrator for one.
    </p>
    <p v-else>Registration is closed on this server. Ask an administrator for an account.</p>
    <p>Already have an account? <RouterLink to="login">Sign in</RouterLink>.</p>
  </section>
</template>
