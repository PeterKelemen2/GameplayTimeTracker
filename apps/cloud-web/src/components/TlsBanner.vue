<script setup lang="ts">
// Shown on every page while the connection is not encrypted (ADR 0003, ADR 0041). It cannot be dismissed. It is a
// status region, not an alert: it is always there and needs no interruption.
import { serverInfoState } from '../stores/serverInfo'
</script>

<template>
  <div v-if="serverInfoState.info && !serverInfoState.info.tls" class="tls-banner" role="status">
    This connection is not encrypted. Passwords and tokens are sent in plain text.
  </div>
</template>

<style scoped>
/* `buttonText` on `buttonNegative` is a pair of the contrast table. */
.tls-banner {
  padding: 0.5rem 1rem;
  background: var(--color-button-negative);
  color: var(--color-button-text);
  font-weight: 600;
  text-align: center;
}
</style>
