<script setup lang="ts">
import PencilIcon from '@gtt/ui/icons/pencil.svg?component'
import TrashIcon from '@gtt/ui/icons/trash.svg?component'
import { ref } from 'vue'
import { commands } from '../bindings'
import { toIpcError, unwrap } from '../ipc'
import type { Matcher, NoFolderReason } from '../models'
import { describeError } from './errors'
import MatcherForm from './MatcherForm.vue'
import { MATCHER_KINDS, NO_FOLDER_MESSAGES, matcherKindLabel } from './matcherKinds'

defineProps<{ gameId: string; matchers: Matcher[]; noFolderReason: NoFolderReason | null }>()
const emit = defineEmits<{ changed: [] }>()

const editingId = ref<string | null>(null)
const actionError = ref<string | null>(null)

function finishEdit(): void {
  editingId.value = null
  emit('changed')
}

async function remove(matcher: Matcher): Promise<void> {
  actionError.value = null
  try {
    await unwrap(commands.processesDelete(matcher.id))
    emit('changed')
  } catch (thrown) {
    actionError.value = describeError(
      toIpcError(thrown),
      'The process matcher could not be deleted.',
    )
  }
}
</script>

<template>
  <section class="panel" aria-labelledby="matchers-title">
    <h2 id="matchers-title">Process matchers</h2>
    <p>
      GTT counts a game as running while a program on your PC matches one of these rules. A game
      with no matcher is not tracked. A rule can match in four ways:
    </p>
    <dl class="kinds">
      <template v-for="(kind, key) in MATCHER_KINDS" :key="key">
        <dt>{{ kind.label }}</dt>
        <dd>{{ kind.help }}</dd>
      </template>
    </dl>
    <p>
      The most exact rule wins. If a program matches a <strong>Program path</strong> rule, only
      those games count it. If not, the game with the deepest matching
      <strong>Program folder</strong> counts it. Only a program that matches neither is counted by
      name or command line. On Linux, Windows games that run through Wine or Proton match by their
      <code>.exe</code> file, as on Windows.
    </p>
    <p v-if="noFolderReason" class="notice">{{ NO_FOLDER_MESSAGES[noFolderReason] }}</p>

    <p v-if="matchers.length === 0" class="notice">
      This game has no process matcher, so GTT does not track it. Add one below.
    </p>
    <ul v-else class="rows">
      <li v-for="matcher in matchers" :key="matcher.id" class="row">
        <MatcherForm
          v-if="editingId === matcher.id"
          class="row__edit"
          :game-id="gameId"
          :matcher="matcher"
          @done="finishEdit"
          @cancel="editingId = null"
        />
        <template v-else>
          <div class="row__main">
            <span class="tag">{{ matcherKindLabel(matcher.kind) }}</span>
            <code>{{ matcher.value }}</code>
          </div>
          <button
            type="button"
            class="icon-btn"
            :aria-label="`Edit matcher ${matcher.value}`"
            @click="editingId = matcher.id"
          >
            <PencilIcon class="icon" />
          </button>
          <button
            type="button"
            class="icon-btn"
            :aria-label="`Delete matcher ${matcher.value}`"
            @click="remove(matcher)"
          >
            <TrashIcon class="icon" />
          </button>
        </template>
      </li>
    </ul>
    <p v-if="actionError" class="alert" role="alert">{{ actionError }}</p>

    <h3 class="form-title">Add a matcher</h3>
    <MatcherForm :game-id="gameId" @done="emit('changed')" />
  </section>
</template>

<style scoped>
.kinds {
  display: grid;
  grid-template-columns: max-content 1fr;
  gap: 0.25rem 1rem;
  margin: 0;
}

.kinds dt {
  font-weight: 600;
}

.kinds dd {
  margin: 0;
}

.form-title {
  font-size: 1.125rem;
}
</style>
