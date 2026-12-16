<script setup lang="ts">
// A button that opens a list of actions (the menu pattern of the WAI-ARIA practices): Enter, Space or the arrow keys
// open it and put the focus on an item; the arrow keys, Home and End move between the items that are enabled; Escape
// closes it and puts the focus back on the button; a click outside, or the focus leaving, closes it too.
import { nextTick, onBeforeUnmount, onMounted, ref, useId } from 'vue'

defineProps<{
  /** The button's text, and the menu's name. */
  label: string
  items: { id: string; label: string; disabled?: boolean }[]
  disabled?: boolean
}>()
const emit = defineEmits<{ select: [id: string] }>()

const listId = useId()
const root = ref<HTMLElement | null>(null)
const trigger = ref<HTMLButtonElement | null>(null)
const list = ref<HTMLElement | null>(null)
const open = ref(false)

/** The items that can take the focus, in order. A disabled button cannot. */
const enabledItems = (): HTMLButtonElement[] =>
  Array.from(list.value?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])

async function openWith(which: 'first' | 'last'): Promise<void> {
  open.value = true
  await nextTick()
  const items = enabledItems()
  ;(which === 'first' ? items[0] : items[items.length - 1])?.focus()
}

async function close(refocus: boolean): Promise<void> {
  open.value = false
  if (!refocus) return
  await nextTick()
  trigger.value?.focus()
}

function toggle(): void {
  if (open.value) void close(false)
  else void openWith('first')
}

function move(step: number): void {
  const items = enabledItems()
  if (items.length === 0) return
  const at = items.indexOf(document.activeElement as HTMLButtonElement)
  const next =
    at === -1 ? (step > 0 ? 0 : items.length - 1) : (at + step + items.length) % items.length
  items[next]?.focus()
}

function onListKey(event: KeyboardEvent): void {
  const items = enabledItems()
  if (event.key === 'ArrowDown') move(1)
  else if (event.key === 'ArrowUp') move(-1)
  else if (event.key === 'Home') items[0]?.focus()
  else if (event.key === 'End') items[items.length - 1]?.focus()
  else return
  event.preventDefault()
}

function onEscape(event: KeyboardEvent): void {
  if (!open.value) return
  event.stopPropagation()
  void close(true)
}

function choose(id: string): void {
  void close(true)
  emit('select', id)
}

// The focus left the menu (Tab, or a click on something else).
function onFocusOut(event: FocusEvent): void {
  const next = event.relatedTarget
  if (open.value && next instanceof Node && !root.value?.contains(next)) open.value = false
}

function onPointerDown(event: PointerEvent): void {
  if (open.value && event.target instanceof Node && !root.value?.contains(event.target)) {
    open.value = false
  }
}

onMounted(() => document.addEventListener('pointerdown', onPointerDown))
onBeforeUnmount(() => document.removeEventListener('pointerdown', onPointerDown))
</script>

<template>
  <div ref="root" class="menu" @keydown.esc="onEscape" @focusout="onFocusOut">
    <button
      ref="trigger"
      type="button"
      class="btn btn--quiet"
      aria-haspopup="menu"
      :aria-expanded="open"
      :aria-controls="open ? listId : undefined"
      :disabled="disabled"
      @click="toggle"
      @keydown.down.prevent="openWith('first')"
      @keydown.up.prevent="openWith('last')"
    >
      {{ label }}
      <span class="menu__caret" aria-hidden="true"></span>
    </button>
    <ul
      v-if="open"
      :id="listId"
      ref="list"
      class="menu__list"
      role="menu"
      :aria-label="label"
      @keydown="onListKey"
    >
      <li v-for="item in items" :key="item.id" role="none">
        <button
          type="button"
          role="menuitem"
          class="menu__item"
          tabindex="-1"
          :disabled="item.disabled"
          @click="choose(item.id)"
        >
          {{ item.label }}
        </button>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.menu {
  position: relative;
  display: inline-block;
}

/* A triangle that follows the text colour, so it needs no colour of its own. */
.menu__caret {
  width: 0;
  height: 0;
  border-inline: 0.3rem solid transparent;
  border-top: 0.35rem solid currentcolor;
}

.menu__list {
  position: absolute;
  z-index: 10;
  top: calc(100% + 0.25rem);
  left: 0;
  min-width: 100%;
  margin: 0;
  padding: 0.25rem;
  list-style: none;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-surface);
  box-shadow: var(--shadow-raised);
}

.menu__item {
  display: block;
  width: 100%;
  padding: 0.5rem 0.75rem;
  border: 0;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--color-text);
  text-align: left;
  white-space: nowrap;
  cursor: pointer;
}

/* Text on `--color-background` is a pair of the contrast table, like text on the panel's `--color-surface`. */
.menu__item:hover:not(:disabled),
.menu__item:focus-visible {
  background: var(--color-background);
}

.menu__item:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}
</style>
