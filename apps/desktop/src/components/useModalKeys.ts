// The keyboard rules of a modal dialog: Escape closes it, and Tab stays inside it, because the rest of the page is
// behind it. The dialog moves the focus into itself when it opens, and gives it back when it closes.
import { onBeforeUnmount, onMounted, type Ref } from 'vue'

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])'

/** `close` is called for Escape. It decides whether the dialog may close now (a running command must finish first). */
export function useModalKeys(dialog: Ref<HTMLElement | null>, close: () => void): void {
  function onKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.preventDefault()
      close()
      return
    }
    if (event.key !== 'Tab') return
    const root = dialog.value
    if (root === null) return
    const items = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)]
    const first = items[0]
    const last = items[items.length - 1]
    if (first === undefined || last === undefined) {
      event.preventDefault()
      return
    }
    const active = document.activeElement
    const outside = !root.contains(active)
    if (event.shiftKey && (outside || active === first)) {
      event.preventDefault()
      last.focus()
    } else if (!event.shiftKey && (outside || active === last)) {
      event.preventDefault()
      first.focus()
    }
  }

  onMounted(() => document.addEventListener('keydown', onKeydown))
  onBeforeUnmount(() => document.removeEventListener('keydown', onKeydown))
}
