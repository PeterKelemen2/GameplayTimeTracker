<script setup lang="ts">
// The heading of a page. After a navigation the app moves the focus here (see App.vue), so a screen reader reads the
// new page's title and a keyboard user starts at the top of it.
</script>

<template>
  <h1 id="page-heading" class="page-heading" tabindex="-1"><slot /></h1>
</template>

<style scoped>
.page-heading {
  font-size: 1.75rem;
  line-height: 1.25;
}

/* A mouse click on a link does not need the ring on the heading that follows. */
.page-heading:focus:not(:focus-visible) {
  outline: none;
}
</style>
