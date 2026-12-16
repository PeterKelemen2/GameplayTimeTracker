// The theme list and the active theme for the Appearance section, and the actions on them (desktop.md § Themes).
// The core is the only source of truth: every action goes through a command and then reloads the list.
import { reactive, shallowReactive } from 'vue'
import {
  commands,
  events,
  type ActiveTheme_Serialize as ActiveTheme,
  type ThemeProfile_Serialize as ThemeProfile,
  type ThemeSummary_Serialize as ThemeSummary,
} from '../../bindings'
import { toIpcError, unwrap, type IpcError } from '../../ipc'
import { listenAll } from '../../stores/events'
import { describeThemeError } from './errors'

/** At most this many repaired values of an imported file are listed. */
const MAX_LISTED_ISSUES = 5

export function useThemes() {
  // Shallow: the lists are replaced as a whole, and a theme document is deeply nested JSON that Vue need not track.
  const state = shallowReactive({
    /** Built-in themes first, then the others by name (`themes_list`). */
    themes: [] as ThemeSummary[],
    active: null as ActiveTheme | null,
    loaded: false,
    error: null as IpcError | null,
  })

  /** What the last import or export did, for the user. */
  const files = reactive({
    /** True while a file picker is open or a file is being read or written. */
    busy: false,
    notice: null as string | null,
    /** What the validator repaired in the last imported file. */
    issues: [] as string[],
    error: null as string | null,
  })

  let loads = 0
  let started: Promise<void> | undefined
  let stopListening: (() => void) | undefined
  let stopped = false

  async function reload(): Promise<void> {
    const mine = ++loads
    try {
      const [themes, active] = await Promise.all([
        unwrap(commands.themesList()),
        unwrap(commands.themesActive()),
      ])
      if (mine !== loads) return
      state.themes = themes
      state.active = active
      state.loaded = true
      state.error = null
    } catch (thrown) {
      if (mine === loads) state.error = toIpcError(thrown)
    }
  }

  /** Listens for theme changes, then loads. Safe to call once; `stop` ends it. */
  function start(): Promise<void> {
    started ??= (async () => {
      stopped = false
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
    return started
  }

  function stop(): void {
    stopped = true
    stopListening?.()
    stopListening = undefined
    started = undefined
    loads += 1 // An answer that is still on its way is dropped.
  }

  function clearFeedback(): void {
    files.notice = null
    files.issues = []
    files.error = null
  }

  /** The id of the pinned theme, or `null` in System mode. */
  const selectedId = (): string | null => state.active?.selected_id ?? null

  /** Pins a theme, or with `null` follows the OS. Throws an `IpcError` when refused. */
  async function select(id: string | null): Promise<void> {
    clearFeedback()
    await unwrap(commands.themesSetActive(id))
    await reload()
  }

  /** Copies a theme (built-in or not) as a new custom theme. Throws an `IpcError` when refused. */
  async function duplicate(id: string): Promise<ThemeProfile> {
    clearFeedback()
    const copy = await unwrap(commands.themesDuplicate(id, null))
    files.notice = `Created “${copy.name}”.`
    await reload()
    return copy
  }

  /** Throws an `IpcError` when refused, for example `theme.conflict`. */
  async function rename(id: string, name: string): Promise<void> {
    clearFeedback()
    await unwrap(commands.themesUpdate(id, { name }))
    await reload()
  }

  /** Throws an `IpcError` when refused. Deleting the pinned theme returns to System mode in the core. */
  async function remove(id: string): Promise<void> {
    clearFeedback()
    await unwrap(commands.themesDelete(id))
    await reload()
  }

  /**
   * Opens the native file picker from Rust and imports the file that the user picks. The page sends no path
   * (ADR 0014). Cancelling is no error and says nothing.
   */
  async function importTheme(): Promise<void> {
    if (files.busy) return
    files.busy = true
    clearFeedback()
    try {
      const imported = await unwrap(commands.themesImportViaPicker())
      if (imported === null) return
      files.notice = `Imported “${imported.profile.name}”.`
      files.issues = listIssues(imported.issues.map((issue) => issue.message))
      await reload()
    } catch (thrown) {
      files.error = describeThemeError(toIpcError(thrown), 'This file cannot be imported.')
    } finally {
      files.busy = false
    }
  }

  /** Opens the native save dialog from Rust and writes the theme to the file that the user picks. */
  async function exportTheme(theme: Pick<ThemeSummary, 'id' | 'name'>): Promise<void> {
    if (files.busy) return
    files.busy = true
    clearFeedback()
    try {
      const written = await unwrap(commands.themesExportViaPicker(theme.id))
      if (written) files.notice = `Exported “${theme.name}”.`
    } catch (thrown) {
      const error = toIpcError(thrown)
      files.error = describeThemeError(error, 'The theme could not be exported.')
      if (error.code === 'theme.not_found') void reload()
    } finally {
      files.busy = false
    }
  }

  return {
    state,
    files,
    start,
    stop,
    reload,
    selectedId,
    select,
    duplicate,
    rename,
    remove,
    importTheme,
    exportTheme,
  }
}

export type ThemesApi = ReturnType<typeof useThemes>

/** The first few messages of the validator, then how many more there are. */
function listIssues(messages: string[]): string[] {
  const listed = messages.slice(0, MAX_LISTED_ISSUES)
  const more = messages.length - listed.length
  return more > 0 ? [...listed, `And ${more} more.`] : listed
}
