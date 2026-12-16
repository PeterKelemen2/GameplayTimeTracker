import {
  checkContrast,
  DARK_THEME,
  LIGHT_THEME,
  TOKEN_GROUPS,
  TOKENS,
  type Theme,
  type TokenSpec,
} from '@gtt/ui/theme'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores, startStores } from '../../stores'
import { commands, emit, fail, ok, resetCore } from '../../test/core'
import { alerts, button, field, text } from '../../test/dom'
import { setThemePreview, startTheme } from '../../theme'
import { CUSTOM_ID, customSummary, profileOf } from './fixtures'
import ThemeEditor from './ThemeEditor.vue'
import { SAVE_DELAY_MS } from './useThemeEditor'

vi.mock('../../bindings', () => import('../../test/core'))

const tokens: readonly TokenSpec[] = TOKENS
const root = document.documentElement
const cssVar = (name: string) => root.style.getPropertyValue(name)

let wrapper: VueWrapper | undefined
let stopTheme: (() => void) | undefined

/** The document that the last `themes_update` call carried. */
function lastSaved(): Theme {
  const call = commands.themesUpdate.mock.calls.at(-1) ?? []
  return (call[1] as { document: Theme }).document
}

/** A promise that the test settles by hand. */
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

function valueAt(theme: Theme, path: string): unknown {
  const [section, key] = path.split('.') as [string, string]
  return (theme as unknown as Record<string, Record<string, unknown>>)[section]?.[key]
}

function mountEditor(doc: Theme = DARK_THEME as Theme, name = 'Night') {
  wrapper = mount(ThemeEditor, {
    props: {
      profile: { ...profileOf(customSummary()), document: structuredClone(doc) as unknown },
      name,
    } as never,
    attachTo: document.body,
  })
  return wrapper
}

/** Lets the debounce elapse and the save finish. */
async function settle(): Promise<void> {
  await vi.advanceTimersByTimeAsync(SAVE_DELAY_MS)
  await flushPromises()
}

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  resetCore()
  root.removeAttribute('style')
  // The core stores what it is given and returns it.
  commands.themesUpdate.mockImplementation(async (id, patch) =>
    ok({
      ...profileOf(customSummary()),
      id,
      document: (patch as { document: unknown }).document,
    }),
  )
  stopTheme = startTheme()
  await startStores()
  await flushPromises()
})

afterEach(() => {
  wrapper?.unmount()
  wrapper = undefined
  stopTheme?.()
  setThemePreview(null)
  resetStores()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('the generated editor', () => {
  it('has one control for every token, in the order of the token groups', () => {
    mountEditor()
    const legends = [...document.body.querySelectorAll('legend')].map((l) => l.textContent)
    expect(legends).toEqual(TOKEN_GROUPS.filter((group) => tokens.some((t) => t.group === group)))

    for (const group of TOKEN_GROUPS) {
      const fieldset = [...document.body.querySelectorAll('fieldset')].find(
        (f) => f.querySelector('legend')?.textContent === group,
      )
      const labels = [...(fieldset?.querySelectorAll('label') ?? [])].map((l) => l.textContent)
      expect(labels).toEqual(tokens.filter((t) => t.group === group).map((t) => t.label))
    }
  })

  it('has a control of the right kind for every token, showing the theme value', () => {
    mountEditor()
    const observed: unknown[] = []
    const expected: unknown[] = []
    for (const token of tokens) {
      const control = field(token.label).element as HTMLInputElement
      const value = valueAt(DARK_THEME as Theme, token.path)
      if (token.kind === 'color') {
        observed.push([token.path, control.type, control.value])
        expected.push([token.path, 'text', value])
      } else if (token.kind === 'boolean') {
        observed.push([token.path, control.type, control.checked])
        expected.push([token.path, 'checkbox', value])
      } else {
        observed.push([
          token.path,
          control.type,
          control.min,
          control.max,
          control.step,
          Number(control.value),
        ])
        expected.push([
          token.path,
          'range',
          String(token.min),
          String(token.max),
          String(token.step),
          value,
        ])
      }
    }
    expect(observed).toEqual(expected)
  })

  it('has unique labels, so each control can be found by its label', () => {
    const labels = tokens.map((t) => t.label)
    expect(new Set(labels).size).toBe(labels.length)
  })

  it('saves a change to every token, whatever its kind', async () => {
    mountEditor()
    const wanted: unknown[] = []
    const saved: unknown[] = []
    for (const token of tokens) {
      commands.themesUpdate.mockClear()
      const control = field(token.label)
      let value: string | number | boolean
      if (token.kind === 'color') {
        value = '#123456'
        await control.setValue(value)
      } else if (token.kind === 'boolean') {
        value = !token.default
        await control.setValue(value)
      } else {
        value = token.max
        await control.setValue(String(value))
      }
      await settle()
      wanted.push([token.path, 1, value])
      saved.push([
        token.path,
        commands.themesUpdate.mock.calls.length,
        valueAt(lastSaved(), token.path),
      ])
    }
    expect(saved).toEqual(wanted)
  })

  it('shows nothing for a group that has no token', () => {
    mountEditor()
    for (const legend of document.body.querySelectorAll('legend')) {
      expect(legend.closest('fieldset')?.querySelectorAll('input').length).toBeGreaterThan(0)
    }
  })
})

describe('colors', () => {
  it('shows an inline error for text that is not a color, and does not save it', async () => {
    mountEditor()
    const input = field('Background')
    await input.setValue('red; background: url(https://attacker.example)')
    await settle()

    expect(alerts()).toEqual(['Not saved. Use #RGB, #RRGGBB or #RRGGBBAA, for example #1E2030.'])
    expect(input.attributes('aria-invalid')).toBe('true')
    expect(input.attributes('aria-describedby')).toBe(
      document.body.querySelector('[role="alert"]')?.id,
    )
    expect(commands.themesUpdate).not.toHaveBeenCalled()
    expect(cssVar('--color-background')).toBe('#1e2030')
    expect(root.getAttribute('style')).not.toContain('attacker')
  })

  it('refuses text that almost is a color', async () => {
    mountEditor()
    const shown: number[] = []
    for (const bad of [
      '#12',
      '#12345',
      '#1234567',
      '#GGGGGG',
      '123456',
      '#1E2030 ',
      '#12345678a',
    ]) {
      await field('Background').setValue(bad)
      await settle()
      shown.push(alerts().length)
    }
    expect(shown).toEqual([1, 1, 1, 1, 1, 1, 1])
    expect(commands.themesUpdate).not.toHaveBeenCalled()
  })

  it('accepts the three forms, and saves each as typed', async () => {
    mountEditor()
    const saved: unknown[] = []
    for (const good of ['#abc', '#A1B2C3', '#a1b2c3d4']) {
      await field('Background').setValue(good)
      await settle()
      saved.push([alerts(), valueAt(lastSaved(), 'colors.background')])
    }
    expect(saved).toEqual([
      [[], '#abc'],
      [[], '#A1B2C3'],
      [[], '#a1b2c3d4'],
    ])
  })

  it('clears the error when the text becomes a color, and saves it', async () => {
    mountEditor()
    await field('Text').setValue('#12')
    expect(alerts()).toHaveLength(1)
    await field('Text').setValue('#112233')
    await settle()
    expect(alerts()).toEqual([])
    expect(valueAt(lastSaved(), 'colors.text')).toBe('#112233')
  })

  it('sets the red, green and blue digits from the picker and keeps the alpha digits', async () => {
    mountEditor()
    await field('Shadow color').setValue('#11223380')
    const swatch = document.body.querySelector<HTMLInputElement>(
      'input[type="color"][aria-label="Shadow color: choose a color"]',
    )
    expect(swatch?.value).toBe('#112233')
    swatch!.value = '#ff0000'
    swatch!.dispatchEvent(new Event('input'))
    await settle()
    expect((field('Shadow color').element as HTMLInputElement).value).toBe('#ff000080')
    expect(valueAt(lastSaved(), 'colors.shadow')).toBe('#ff000080')
  })

  it('gives the picker six digits for a short color', async () => {
    mountEditor()
    await field('Text').setValue('#f80')
    const swatch = document.body.querySelector<HTMLInputElement>(
      'input[type="color"][aria-label="Text: choose a color"]',
    )
    expect(swatch?.value).toBe('#ff8800')
  })

  it('has a name for every picker', () => {
    mountEditor()
    for (const input of document.body.querySelectorAll('input[type="color"]')) {
      expect(input.getAttribute('aria-label')).toMatch(/: choose a color$/)
    }
  })
})

describe('live apply and saving', () => {
  it('applies the draft to the page at once, and saves after the delay', async () => {
    mountEditor()
    await field('Background').setValue('#aa0000')
    await flushPromises()
    expect(cssVar('--color-background')).toBe('#aa0000')
    expect(commands.themesUpdate).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(SAVE_DELAY_MS - 1)
    expect(commands.themesUpdate).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(commands.themesUpdate).toHaveBeenCalledWith(CUSTOM_ID, {
      document: expect.objectContaining({ version: 1 }),
    })
    expect(valueAt(lastSaved(), 'colors.background')).toBe('#aa0000')
  })

  it('applies a range, a checkbox and the derived tokens to the page', async () => {
    mountEditor()
    await field('Medium radius').setValue('20')
    await field('Shadows').setValue(false)
    await field('Gradients').setValue(false)
    await flushPromises()
    expect(cssVar('--radius-md')).toBe('20px')
    expect(cssVar('--shadow-card')).toBe('none')
    expect(cssVar('--card-background')).toBe('#414769')
  })

  it('waits for a quiet moment: a run of edits makes one save with all of them', async () => {
    mountEditor()
    await field('Background').setValue('#101010')
    await vi.advanceTimersByTimeAsync(200)
    await field('Text').setValue('#f0f0f0')
    await vi.advanceTimersByTimeAsync(200)
    await field('Medium radius').setValue('3')
    expect(commands.themesUpdate).not.toHaveBeenCalled()
    await settle()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    const saved = lastSaved()
    expect(valueAt(saved, 'colors.background')).toBe('#101010')
    expect(valueAt(saved, 'colors.text')).toBe('#f0f0f0')
    expect(valueAt(saved, 'shape.radiusMedium')).toBe(3)
  })

  it('does not save when a value is set to what it already is', async () => {
    mountEditor()
    await field('Background').setValue('#1E2030')
    await field('Animations').setValue(true)
    await settle()
    expect(commands.themesUpdate).not.toHaveBeenCalled()
  })

  it('never has two saves at once: an edit during a save is saved after it', async () => {
    const first = deferred<unknown>()
    commands.themesUpdate.mockImplementationOnce(() => first.promise as never)
    mountEditor()
    await field('Background').setValue('#111111')
    await settle()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)

    await field('Text').setValue('#eeeeee')
    await settle()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)

    first.resolve(
      ok({ ...profileOf(customSummary()), document: commands.themesUpdate.mock.calls[0]![1] }),
    )
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(2)
    expect(valueAt(lastSaved(), 'colors.background')).toBe('#111111')
    expect(valueAt(lastSaved(), 'colors.text')).toBe('#eeeeee')
    // The page kept the newest draft all along.
    expect(cssVar('--color-text')).toBe('#eeeeee')
  })

  it('shows the stored value when the core changed what it was given', async () => {
    commands.themesUpdate.mockImplementation(async (id, patch) => {
      const document = structuredClone((patch as { document: Theme }).document)
      document.shape.radiusLarge = 7
      return ok({ ...profileOf(customSummary()), id, document })
    })
    mountEditor()
    await field('Large radius').setValue('30')
    await flushPromises()
    expect(cssVar('--radius-lg')).toBe('30px')
    await settle()
    expect((field('Large radius').element as HTMLInputElement).value).toBe('7')
    expect(cssVar('--radius-lg')).toBe('7px')
  })

  it('keeps a newer edit when an older save comes back with other values', async () => {
    const older = deferred<unknown>()
    commands.themesUpdate.mockImplementationOnce(() => older.promise as never)
    mountEditor()
    await field('Large radius').setValue('30')
    await settle()
    await field('Large radius').setValue('12')
    older.resolve(
      ok({
        ...profileOf(customSummary()),
        document: {
          ...structuredClone(DARK_THEME),
          shape: { ...DARK_THEME.shape, radiusLarge: 30 },
        },
      }),
    )
    await flushPromises()
    expect((field('Large radius').element as HTMLInputElement).value).toBe('12')
    expect(cssVar('--radius-lg')).toBe('12px')
  })

  it('shows a refused save inline, keeps the draft on the page, and tries again at the next edit', async () => {
    commands.themesUpdate.mockResolvedValueOnce(
      fail('theme.not_found', 'There is no such theme') as never,
    )
    mountEditor()
    await field('Background').setValue('#222222')
    await settle()
    expect(alerts()).toEqual(['The changes could not be saved. There is no such theme'])
    expect(text()).toContain('Not saved.')
    expect(cssVar('--color-background')).toBe('#222222')

    await field('Text').setValue('#dddddd')
    await settle()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(2)
    expect(valueAt(lastSaved(), 'colors.background')).toBe('#222222')
    expect(alerts()).toEqual([])
    expect(text()).toContain('All changes are saved.')
  })

  it('says when it saves and when everything is saved', async () => {
    mountEditor()
    expect(text()).toContain('All changes are saved.')
    await field('Background').setValue('#333333')
    expect(text()).toContain('Saving soon…')
    await settle()
    expect(text()).toContain('All changes are saved.')
  })

  it('puts the opening document back, and saves it, with Revert changes', async () => {
    mountEditor()
    await field('Background').setValue('#444444')
    await field('Medium radius').setValue('2')
    await settle()
    commands.themesUpdate.mockClear()

    await button('Revert changes').trigger('click')
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(lastSaved()).toEqual(DARK_THEME)
    expect((field('Background').element as HTMLInputElement).value).toBe('#1E2030')
    expect((field('Medium radius').element as HTMLInputElement).value).toBe('8')
    expect(cssVar('--color-background')).toBe('#1e2030')
  })
})

describe('leaving the editor', () => {
  it('previews an inactive theme while it is open, and shows the active theme again after Done', async () => {
    // The active theme is Dark (System mode); the theme being edited is light.
    mountEditor(LIGHT_THEME as Theme)
    await flushPromises()
    expect(cssVar('--color-background')).toBe('#f3f5fa')
    expect(root.style.getPropertyValue('color-scheme')).toBe('light')

    await field('Background').setValue('#fafafa')
    await settle()
    expect(cssVar('--color-background')).toBe('#fafafa')

    await button('Done').trigger('click')
    await flushPromises()
    expect(wrapper?.emitted('close')).toHaveLength(1)
    wrapper?.unmount()
    wrapper = undefined
    await flushPromises()
    expect(cssVar('--color-background')).toBe('#1e2030')
    expect(root.style.getPropertyValue('color-scheme')).toBe('dark')
  })

  it('saves what is waiting on Done, then closes', async () => {
    mountEditor()
    await field('Background').setValue('#555555')
    await button('Done').trigger('click')
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(valueAt(lastSaved(), 'colors.background')).toBe('#555555')
    expect(wrapper?.emitted('close')).toHaveLength(1)
  })

  it('stays open on Done while the core refuses the save', async () => {
    commands.themesUpdate.mockResolvedValue(fail('internal.database', 'Database error') as never)
    mountEditor()
    await field('Background').setValue('#555555')
    await button('Done').trigger('click')
    await flushPromises()
    expect(wrapper?.emitted('close')).toBeUndefined()
    expect(alerts()).toEqual(['The changes could not be saved. Database error'])
  })

  it('saves what is waiting when the page is left, and shows the active theme again', async () => {
    mountEditor()
    await field('Background').setValue('#666666')
    await flushPromises()
    expect(cssVar('--color-background')).toBe('#666666')

    wrapper?.unmount()
    wrapper = undefined
    await flushPromises()
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(valueAt(lastSaved(), 'colors.background')).toBe('#666666')
    expect(cssVar('--color-background')).toBe('#1e2030')
  })

  it('is not replaced by a reload of the active theme while it is open', async () => {
    mountEditor()
    await field('Background').setValue('#777777')
    await flushPromises()
    emit('theme-changed', { mode: 'system', resolved_id: 'x', color_scheme: 'dark' })
    emit('core-resync')
    await flushPromises()
    expect(cssVar('--color-background')).toBe('#777777')
  })
})

describe('reduced motion', () => {
  it('follows ui.reduced_motion in the preview', async () => {
    stopTheme?.()
    resetStores()
    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': true }))
    stopTheme = startTheme()
    await startStores()
    mountEditor()
    await flushPromises()
    expect(cssVar('--motion-scale')).toBe('0')

    await field('Animation speed (duration multiplier)').setValue('2')
    await flushPromises()
    expect(cssVar('--motion-scale')).toBe('0')

    commands.settingsGetAll.mockResolvedValue(ok({ 'ui.reduced_motion': false }))
    emit('settings-changed', { keys: ['ui.reduced_motion'] })
    await flushPromises()
    expect(cssVar('--motion-scale')).toBe('2')
    expect(cssVar('--color-background')).toBe('#1e2030')
  })

  it('follows the theme’s own animations setting', async () => {
    mountEditor()
    await field('Animation speed (duration multiplier)').setValue('1.5')
    await flushPromises()
    expect(cssVar('--motion-scale')).toBe('1.5')
    await field('Animations').setValue(false)
    await flushPromises()
    expect(cssVar('--motion-scale')).toBe('0')
  })

  it('follows the OS setting prefers-reduced-motion, also when it changes', async () => {
    const listeners = new Set<() => void>()
    const query = {
      matches: true,
      addEventListener: (_: string, listener: () => void) => listeners.add(listener),
      removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
    }
    const original = window.matchMedia
    window.matchMedia = (() => query) as unknown as typeof window.matchMedia
    try {
      mountEditor()
      await field('Animation speed (duration multiplier)').setValue('2')
      await flushPromises()
      expect(cssVar('--motion-scale')).toBe('0')

      query.matches = false
      for (const listener of listeners) listener()
      expect(cssVar('--motion-scale')).toBe('2')
    } finally {
      window.matchMedia = original
    }
  })
})

describe('contrast warnings', () => {
  it('lists no warning for a theme that meets every pair', () => {
    mountEditor()
    expect(text()).not.toContain('Contrast warnings')
  })

  it('lists no warning for the Light theme either', () => {
    mountEditor(LIGHT_THEME as Theme)
    expect(text()).not.toContain('Contrast warnings')
  })

  it('lists each failing pair with its ratio, its minimum and the colors involved', async () => {
    mountEditor()
    await field('Text').setValue('#1E2030') // The same as the background: ratio 1.
    await flushPromises()

    const draft = structuredClone(DARK_THEME) as Theme
    draft.colors.text = '#1E2030'
    const failing = checkContrast(draft).filter((r) => !r.passes)
    expect(failing.length).toBeGreaterThan(1)

    const section = document.body.querySelector('.contrast')
    expect(section?.querySelector('h4')?.textContent).toContain(`(${failing.length})`)
    const items = [...(section?.querySelectorAll('li') ?? [])].map((li) =>
      li.textContent?.replace(/\s+/g, ' ').trim(),
    )
    expect(items).toHaveLength(failing.length)
    expect(items).toContain('Text #1E2030 on Background #1E2030: 1.00 to 1, needs 4.5 to 1')
    expect(
      items.some((item) =>
        /^Text #1E2030 on Surface \(panels, dialogs, menus\) #272A3F: 1\.\d\d to 1, needs 4\.5 to 1$/.test(
          item ?? '',
        ),
      ),
    ).toBe(true)
  })

  it('shows a mark pair with its own minimum', async () => {
    mountEditor()
    await field('Focus ring').setValue('#1E2030')
    await flushPromises()
    expect(text()).toContain('Focus ring #1E2030 on Background #1E2030: 1.00 to 1, needs 3 to 1')
  })

  it('does not block saving, and goes away when the pair is fixed', async () => {
    mountEditor()
    await field('Text').setValue('#1E2030')
    await settle()
    expect(text()).toContain('Contrast warnings')
    expect(commands.themesUpdate).toHaveBeenCalledTimes(1)
    expect(valueAt(lastSaved(), 'colors.text')).toBe('#1E2030')

    await field('Text').setValue('#DAE4FF')
    await flushPromises()
    expect(text()).not.toContain('Contrast warnings')
  })

  it('does not run for text that is not a color', async () => {
    mountEditor()
    await field('Text').setValue('nope')
    await flushPromises()
    expect(text()).not.toContain('Contrast warnings')
  })
})

describe('the editor of a theme that holds odd values', () => {
  it('opens with the built-in value for anything the document lacks', () => {
    const odd = structuredClone(DARK_THEME) as unknown as Record<string, Record<string, unknown>>
    odd['colors']!['text'] = 'not a color'
    delete odd['shape']
    mountEditor(odd as unknown as Theme)
    expect((field('Text').element as HTMLInputElement).value).toBe('#DAE4FF')
    expect((field('Large radius').element as HTMLInputElement).value).toBe('14')
  })
})

it('names the theme in its heading, and moves the focus there', async () => {
  mountEditor(DARK_THEME as Theme, 'Night “shift”')
  await flushPromises()
  const heading = document.body.querySelector('h3')
  expect(heading?.textContent).toBe('Edit “Night “shift””')
  expect(document.activeElement).toBe(heading)
})
