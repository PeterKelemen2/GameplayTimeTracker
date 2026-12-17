<script setup lang="ts">
// The shell: the plain-HTTP banner, the header, and the page. After each navigation the focus moves to the page
// heading and the tab title changes, so a screen reader and a keyboard user know the page changed.
import { RouterView, useRoute, useRouter } from '@gtt/ui/router'
import { computed, nextTick, ref, watch } from 'vue'
import AppHeader from './components/AppHeader.vue'
import TlsBanner from './components/TlsBanner.vue'
import { PAGE_TITLES, type routes } from './routes'
import { loadServerInfo, serverInfoState } from './stores/serverInfo'

const route = useRoute<typeof routes>()
const router = useRouter<typeof routes>()
const retrying = ref(false)
const unreachable = computed(() => serverInfoState.error !== null && serverInfoState.info === null)

watch(
  () => route.name,
  async (name, previous) => {
    document.title = name ? `${PAGE_TITLES[name]} – GTT Cloud` : 'GTT Cloud'
    // The first page needs no move: the page starts at its top.
    if (previous === null) return
    await nextTick()
    document.getElementById('page-heading')?.focus()
  },
)

async function retry(): Promise<void> {
  retrying.value = true
  await loadServerInfo()
  retrying.value = false
  // The guard decides again where the user belongs.
  await router.replace('home')
}
</script>

<template>
  <TlsBanner />
  <AppHeader />
  <div v-if="unreachable" class="unreachable alert" role="alert">
    Cannot reach the server.
    <button type="button" class="btn btn--quiet" :disabled="retrying" @click="retry">
      Try again
    </button>
  </div>
  <main id="main">
    <RouterView />
  </main>
</template>

<style scoped>
.unreachable {
  margin: 1rem;
}
</style>
