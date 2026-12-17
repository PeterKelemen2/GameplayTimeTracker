// Applies the built-in theme (frontend.md § Theming). The web UI has one fixed theme per color scheme and follows the
// browser's `prefers-color-scheme`: Dark by default, Light when the browser asks for it. Per-user web themes are out
// of scope for v1.
import { applyTheme, BUILTIN_THEMES } from '@gtt/ui/theme'

const LIGHT_QUERY = '(prefers-color-scheme: light)'

/** Writes the theme to the page and writes it again when the browser's color scheme changes. Returns a stop function. */
export function startTheme(): () => void {
  const query = typeof window.matchMedia === 'function' ? window.matchMedia(LIGHT_QUERY) : null
  let dispose: (() => void) | undefined
  const apply = (): void => {
    dispose?.()
    dispose = applyTheme(query?.matches ? BUILTIN_THEMES.light : BUILTIN_THEMES.dark)
  }
  apply()
  query?.addEventListener('change', apply)
  return () => {
    query?.removeEventListener('change', apply)
    dispose?.()
  }
}
