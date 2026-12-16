<script setup lang="ts">
import SettingToggle from './SettingToggle.vue'
</script>

<template>
  <section class="panel" aria-labelledby="settings-general">
    <h2 id="settings-general">General</h2>
    <SettingToggle
      setting-key="window.close_to_tray"
      label="Keep running in the tray when the window closes"
      help="GTT tracks your games only while it runs."
    />
    <SettingToggle
      setting-key="startup.launch_on_login"
      label="Start GTT when you log in"
      help="Tracking then starts as soon as you log in."
    />
    <SettingToggle setting-key="startup.start_minimized" label="Start hidden in the tray" />
    <SettingToggle setting-key="ui.reduced_motion" label="Reduce motion" />
  </section>
</template>
