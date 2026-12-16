// The state of the theme editor: the draft document, the live preview and the debounced save (desktop.md § Themes).
//
// - The draft is a complete theme. Every edit changes one value by its token path, shows the draft on the page at
//   once (`setThemePreview`, which `startTheme` applies with the theme engine) and schedules a save.
// - A save sends the whole draft with `themes_update`. The core validates it and returns the stored document. If that
//   differs from the draft, the stored one replaces it, unless the user has edited since: that edit has its own save.
// - Saves never overlap: one runs at a time, and it loops until the core has the newest draft.
// - Closing the editor (or leaving the page) clears the preview, so the active theme shows again, and saves what is
//   still waiting.
import { checkContrast, parseTheme, type ContrastResult, type Theme } from '@gtt/ui/theme'
import { computed, onBeforeUnmount, reactive, shallowRef } from 'vue'
import { commands, type ThemeProfile_Serialize as ThemeProfile } from '../../bindings'
import { toIpcError, unwrap, type IpcError } from '../../ipc'
import { setThemePreview } from '../../theme'
import { readToken, withToken, type TokenValue } from './tokenValues'

/** Quiet time after the last edit before the draft is saved. */
export const SAVE_DELAY_MS = 300

export function useThemeEditor(profile: Pick<ThemeProfile, 'id' | 'document'>) {
  // `parseTheme` always gives a complete, valid theme, whatever the document holds.
  const opening: Theme = parseTheme(profile.document).theme
  const draft = shallowRef<Theme>(structuredClone(opening))
  const state = reactive({
    /** True from an edit until the core has stored it. */
    unsaved: false,
    saving: false,
    error: null as IpcError | null,
  })

  let version = 0
  let savedVersion = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let running: Promise<void> | undefined

  setThemePreview(draft.value)

  function show(theme: Theme): void {
    draft.value = theme
    setThemePreview(theme)
  }

  function clearTimer(): void {
    if (timer !== undefined) clearTimeout(timer)
    timer = undefined
  }

  async function run(): Promise<void> {
    state.saving = true
    try {
      while (savedVersion < version) {
        const sent = version
        try {
          const stored = await unwrap(commands.themesUpdate(profile.id, { document: draft.value }))
          savedVersion = sent
          state.error = null
          if (version === sent) adopt(stored.document)
        } catch (thrown) {
          // The draft stays as it is, unsaved. The next edit, or Done, tries again.
          state.error = toIpcError(thrown)
          return
        }
      }
    } finally {
      state.saving = false
      state.unsaved = savedVersion < version
    }
  }

  /** Saves the draft now, if it is not saved. Never rejects: a failure is in `state.error`. */
  function flush(): Promise<void> {
    clearTimer()
    if (savedVersion >= version && running === undefined) return Promise.resolve()
    running ??= run().finally(() => {
      running = undefined
    })
    return running
  }

  /** The core stored `document`. If it is not what was sent, the user sees what is stored. */
  function adopt(document: unknown): void {
    const stored = parseTheme(document).theme
    if (JSON.stringify(stored) !== JSON.stringify(draft.value)) show(stored)
  }

  function change(next: Theme): void {
    version += 1
    state.unsaved = true
    show(next)
  }

  /** Sets one value of the draft by token path. Does nothing if the value is the same. */
  function edit(path: string, value: TokenValue): void {
    if (readToken(draft.value, path) === value) return
    change(withToken(draft.value, path, value))
    clearTimer()
    timer = setTimeout(() => void flush(), SAVE_DELAY_MS)
  }

  /** Puts the document back as it was when the editor opened, and saves it at once. */
  async function revert(): Promise<void> {
    clearTimer()
    change(structuredClone(opening))
    await flush()
  }

  /** Saves what is waiting. True when the core has the newest draft. */
  async function finish(): Promise<boolean> {
    await flush()
    return state.error === null && savedVersion >= version
  }

  const contrast = computed<ContrastResult[]>(() => checkContrast(draft.value))
  const failing = computed(() => contrast.value.filter((result) => !result.passes))

  onBeforeUnmount(() => {
    setThemePreview(null)
    void flush()
  })

  return { draft, state, edit, revert, finish, flush, failing }
}
