// Applies the active theme (frontend.md § Theming, desktop.md § Themes, ADR 0017).
//
// The core decides which theme is active: the pinned one, or in System mode Dark or Light from the OS setting, which
// the shell reads from the native window (never from the webview's `prefers-color-scheme`). The UI asks for it with
// `themes_active` and applies its document. The core has validated the document, and the engine normalises it once
// more: nothing from IPC reaches CSS unchecked.
import { applyTheme, DEFAULT_THEME, parseTheme, type Theme } from '@gtt/ui/theme'
import { shallowRef, watch } from 'vue'
import { commands, events } from './bindings'
import { toIpcError, unwrap } from './ipc'
import { useSettings } from './stores'
import { listenAll } from './stores/events'

/** A theme that the theme editor shows instead of the active one; `null` when none. */
const preview = shallowRef<Readonly<Theme> | null>(null)

/**
 * Shows `theme` on the page instead of the active theme, until it is called with `null`. The theme editor uses it for
 * a live preview of the theme being edited, active or not. The running `startTheme` writes it with `applyTheme`, so
 * the preview follows `ui.reduced_motion` and the OS setting like any theme, and an event that reloads the active
 * theme does not replace it. The theme goes through the engine's normalisation, like every other.
 */
export function setThemePreview(theme: Readonly<Theme> | null): void {
  preview.value = theme
}

/**
 * Writes the built-in Dark theme to the page at once, then the active theme when the core answers. Applies it again
 * on `theme-changed` and `core-resync` (reloaded from the core), and when `ui.reduced_motion` changes. Returns a
 * function that stops all of it.
 *
 * If `themes_active` fails, the page keeps the theme it shows: Dark until a load has worked. The error goes to the
 * console; the app stays usable.
 */
export function startTheme(): () => void {
  const settings = useSettings()
  let theme: Readonly<Theme> = DEFAULT_THEME
  let disposeTheme: (() => void) | undefined
  let stopped = false
  let loads = 0
  let stopListening: (() => void) | undefined

  function apply(): void {
    disposeTheme?.()
    disposeTheme = applyTheme(preview.value ?? theme, {
      reducedMotion: settings.reducedMotion.value,
    })
  }

  async function reload(): Promise<void> {
    const mine = ++loads
    try {
      const active = await unwrap(commands.themesActive())
      if (stopped || mine !== loads) return
      theme = parseTheme(active.document).theme
      apply()
    } catch (thrown) {
      if (stopped || mine !== loads) return
      console.error('Cannot load the active theme', toIpcError(thrown))
    }
  }

  const stopWatching = watch([settings.reducedMotion, preview], apply, { immediate: true })

  // Listen first, then load, so that a change during the first load is not missed.
  void (async () => {
    const unlisten = await listenAll([
      events.themeChanged.listen(() => void reload()),
      events.coreResync.listen(() => void reload()),
    ])
    if (stopped) {
      unlisten()
      return
    }
    stopListening = unlisten
    await reload()
  })()

  return () => {
    stopped = true
    stopWatching()
    stopListening?.()
    disposeTheme?.()
  }
}
