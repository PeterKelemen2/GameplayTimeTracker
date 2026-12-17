<script setup lang="ts">
// A message about something that worked. The `role="status"` region stays in the page, so a screen reader announces
// the text when it appears (a region that is inserted with its text is often missed).
defineProps<{ message: string | null }>()
</script>

<template>
  <div role="status">
    <p v-if="message" class="notice">{{ message }}</p>
  </div>
</template>
