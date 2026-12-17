<script setup lang="ts">
// The link of a new invite, with a Copy button. The server shows the token only once, so the page keeps the link in
// memory only, and the admin must copy it now. `navigator.clipboard` exists only on a secure page, and a server on
// plain HTTP (ADR 0003) is not one. There the field is selected, and the admin copies it by hand.
import { onMounted, ref } from 'vue'
import FormField from './FormField.vue'
import StatusMessage from './StatusMessage.vue'

const props = defineProps<{ link: string }>()
const emit = defineEmits<{ done: [] }>()

const input = ref<HTMLInputElement | null>(null)
const status = ref<string | null>(null)

async function copy(): Promise<void> {
  input.value?.select()
  try {
    if (!navigator.clipboard) throw new Error('no clipboard API')
    await navigator.clipboard.writeText(props.link)
    status.value = 'The link was copied.'
  } catch {
    status.value =
      'The browser did not copy the link. The link is selected: press Ctrl+C to copy it.'
    input.value?.select()
  }
}

onMounted(() => input.value?.select())
</script>

<template>
  <section class="panel invite-link" aria-labelledby="invite-link-title">
    <h2 id="invite-link-title">New invite link</h2>
    <p>
      This is the only time the link is shown. Copy it now and send it to the person you invite. The
      page cannot show it again.
    </p>
    <FormField v-slot="{ id, describedby }" label="Invite link">
      <input
        :id="id"
        ref="input"
        class="input"
        type="text"
        readonly
        :value="link"
        :aria-describedby="describedby"
        @focus="input?.select()"
      />
    </FormField>
    <StatusMessage :message="status" />
    <div class="form-actions">
      <button type="button" class="btn" @click="copy">Copy link</button>
      <button type="button" class="btn btn--quiet" @click="emit('done')">Done</button>
    </div>
  </section>
</template>
