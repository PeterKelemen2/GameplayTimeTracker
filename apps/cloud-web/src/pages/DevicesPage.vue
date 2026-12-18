<script setup lang="ts">
// The paired desktops (ADR 0043, ADR 0048): rename, the upload and download permissions, and revoke.
import { onMounted, ref } from 'vue'
import type { Device } from '../api/bindings'
import { isApiError } from '../api/client'
import { listDevices } from '../api/endpoints'
import DeviceRow from '../components/DeviceRow.vue'
import PageHeading from '../components/PageHeading.vue'
import { describeError } from '../messages'

const devices = ref<Device[] | null>(null)
const error = ref<string | null>(null)

async function load(): Promise<void> {
  try {
    devices.value = await listDevices()
    error.value = null
  } catch (thrown) {
    if (!isApiError(thrown)) throw thrown
    error.value = describeError(thrown)
  }
}

function replace(device: Device): void {
  devices.value = (devices.value ?? []).map((d) => (d.id === device.id ? device : d))
}

onMounted(load)
</script>

<template>
  <section class="page">
    <PageHeading>Devices</PageHeading>
    <p v-if="error" class="alert" role="alert">{{ error }}</p>
    <p v-else-if="devices === null" class="muted">Loading…</p>
    <p v-else-if="devices.length === 0" class="muted">
      No desktop is paired yet. Pair one from the desktop app's settings.
    </p>
    <ul v-else class="devices">
      <DeviceRow
        v-for="device in devices"
        :key="device.id"
        :device="device"
        @changed="replace"
        @reload="load"
      />
    </ul>
  </section>
</template>

<style scoped>
.devices {
  display: flex;
  flex-direction: column;
  gap: 1rem;
  margin: 0;
  padding: 0;
  list-style: none;
}
</style>
