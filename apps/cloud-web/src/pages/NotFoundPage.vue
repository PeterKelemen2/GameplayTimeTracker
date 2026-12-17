<script setup lang="ts">
import PageHeading from '../components/PageHeading.vue'
</script>

<template>
  <section class="page page--narrow">
    <PageHeading>Page not found</PageHeading>
    <p>This page does not exist. <RouterLink to="home">Go to the start page</RouterLink>.</p>
  </section>
</template>
