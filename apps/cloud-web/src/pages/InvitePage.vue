<script setup lang="ts">
// Redeems an invite link: `/invite?token=…`. The token is handled like the setup token: read once, removed from the
// address at once, kept in memory only, and sent only in the POST body.
import { ref } from 'vue'
import PageHeading from '../components/PageHeading.vue'
import RegistrationForm from '../components/RegistrationForm.vue'
import { takeTokenFromUrl } from '../composables/useUrlToken'

const token = ref<string | undefined>(takeTokenFromUrl())
/** A page that is opened without the token (after a reload, the token is gone) asks for it. */
const askToken = token.value === ''
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>Accept an invite</PageHeading>
    <p>Create your account with this invite.</p>
    <RegistrationForm v-model:token="token" :ask-token="askToken" />
    <p>Already have an account? <RouterLink to="login">Sign in</RouterLink>.</p>
  </section>
</template>
