// Back and forward from the mouse and the keyboard. The webview has no visible URL and no browser history
// here, so the app handles these inputs itself and moves through the router's own history.
import type { Router } from '@gtt/ui/router'

const MOUSE_BACK = 3
const MOUSE_FORWARD = 4

/** Mouse back/forward buttons and Alt+Left / Alt+Right. Returns a function that removes the listeners. */
export function installNavigationShortcuts(
  router: Pick<Router, 'back' | 'forward'>,
  target: Window = window,
): () => void {
  // Some webviews send both `mouseup` and `auxclick` for one press. Only the first one navigates.
  let handledButton: number | null = null

  function onMouse(event: MouseEvent): void {
    if (event.button !== MOUSE_BACK && event.button !== MOUSE_FORWARD) return
    event.preventDefault()
    if (handledButton === event.button) return
    handledButton = event.button
    setTimeout(() => (handledButton = null), 0)
    if (event.button === MOUSE_BACK) router.back()
    else router.forward()
  }

  function onKey(event: KeyboardEvent): void {
    if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    if (event.key === 'ArrowLeft') router.back()
    else if (event.key === 'ArrowRight') router.forward()
    else return
    event.preventDefault()
  }

  target.addEventListener('mouseup', onMouse)
  target.addEventListener('auxclick', onMouse)
  target.addEventListener('keydown', onKey)
  return () => {
    target.removeEventListener('mouseup', onMouse)
    target.removeEventListener('auxclick', onMouse)
    target.removeEventListener('keydown', onKey)
  }
}
