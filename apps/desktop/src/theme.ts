// Applies the theme (frontend.md § Theming). Only the default theme exists until M2 adds the theme profiles.
import { applyTheme, DEFAULT_THEME } from '@gtt/ui/theme'
import { watch } from 'vue'
import { useSettings } from './stores'

/**
 * Writes the theme tokens to the page now, and again each time `ui.reduced_motion` changes (the core sends
 * `settings-changed`, and the settings store reloads). Returns a function that stops it.
 */
export function startTheme(): () => void {
  const settings = useSettings()
  let disposeTheme: (() => void) | undefined
  const stopWatching = watch(
    settings.reducedMotion,
    (reducedMotion) => {
      disposeTheme?.()
      disposeTheme = applyTheme(DEFAULT_THEME, { reducedMotion })
    },
    { immediate: true },
  )
  return () => {
    stopWatching()
    disposeTheme?.()
  }
}
