import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import {
  isDisabled,
  openGame,
  progressEvent,
  section,
  sectionAlerts,
  sectionButton,
  statuses,
} from '../test/backups'
import { commands, emit, fail, ok, resetCore, updated } from '../test/core'
import { deferred } from '../test/deferred'
import { field } from '../test/dom'
import { backupConfig } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof openGame>>
beforeEach(() => {
  resetCore()
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

const SAVE = 'Save settings'
const AUTO_LABEL = 'Back up automatically when a play session ends'
const MINUTES = 'Shortest session that starts an automatic backup, in minutes'
const INCLUDE = 'Include only these files'
const EXCLUDE = 'Leave out these files'
const AUTO = 'Automatic snapshots'
const MANUAL = 'Manual snapshots'
const last = (title: string) => `${title}: how many newest snapshots to keep`
const days = (title: string) => `${title}: how many days to keep a snapshot`
const rule = (title: string) => `${title}: how the two limits combine`

const inSection = (label: string) => field(label, section())
function autoBox(): HTMLInputElement {
  const label = [...section().querySelectorAll('label')].find((l) =>
    l.textContent?.includes(AUTO_LABEL),
  )
  const input = label?.querySelector('input')
  if (!input) throw new Error('no auto checkbox')
  return input
}

/** A policy as its sentence, with each control as its value in brackets (an empty box is `[]`). */
function policySentence(title: string): string {
  const fieldset = [...section().querySelectorAll('fieldset')].find(
    (f) => f.querySelector('legend')?.textContent === title,
  )
  const sentence = fieldset?.querySelector('.policy__sentence')
  if (!sentence) throw new Error(`no policy ${title}`)
  const parts: string[] = []
  for (const child of sentence.children) {
    if (child instanceof HTMLLabelElement) continue
    if (child instanceof HTMLInputElement) parts.push(`[${child.value}]`)
    else if (child instanceof HTMLSelectElement) parts.push(`[${child.selectedOptions[0]?.text}]`)
    else parts.push((child.textContent ?? '').trim())
  }
  return parts.join(' ')
}

const save = async () => {
  await sectionButton(SAVE).trigger('click')
  await flushPromises()
}
/** `backups_config_update` answers with the config that the patch makes. */
const updateGives = (overrides: Parameters<typeof backupConfig>[0]) =>
  commands.backupsConfigUpdate.mockResolvedValue(ok(updated(backupConfig(overrides))))

describe('the stored settings', () => {
  it('fill the form', async () => {
    app = await openGame(
      backupConfig({
        auto_enabled: true,
        min_session_minutes: 15,
        include_globs: ['*.sav', 'profile/**'],
        exclude_globs: ['cache/**'],
      }),
    )
    expect(autoBox().checked).toBe(true)
    expect((inSection(MINUTES).element as HTMLInputElement).value).toBe('15')
    expect((inSection(INCLUDE).element as HTMLTextAreaElement).value).toBe('*.sav\nprofile/**')
    expect((inSection(EXCLUDE).element as HTMLTextAreaElement).value).toBe('cache/**')
  })

  it('show the defaults of a new config: auto off, 60 minutes, no globs', async () => {
    app = await openGame()
    expect(autoBox().checked).toBe(false)
    expect((inSection(MINUTES).element as HTMLInputElement).value).toBe('60')
    expect((inSection(INCLUDE).element as HTMLTextAreaElement).value).toBe('')
    expect((inSection(EXCLUDE).element as HTMLTextAreaElement).value).toBe('')
  })
})

describe('the retention sentence', () => {
  it('reads "Keep the newest [N] snapshots [and | or] snapshots newer than [X] days." for each policy', async () => {
    app = await openGame()
    // The defaults: automatic snapshots newer than 30 days, manual ones with no limit.
    expect(policySentence(AUTO)).toBe(
      'Keep the newest [] snapshots [or] snapshots newer than [30] days.',
    )
    expect(policySentence(MANUAL)).toBe(
      'Keep the newest [] snapshots [or] snapshots newer than [] days.',
    )
  })

  it('shows the stored numbers and rule', async () => {
    app = await openGame(
      backupConfig({
        auto_keep_last: 10,
        auto_keep_days: 7,
        auto_keep_rule: 'and',
        manual_keep_last: 50,
        manual_keep_days: null,
        manual_keep_rule: 'or',
      }),
    )
    expect(policySentence(AUTO)).toBe(
      'Keep the newest [10] snapshots [and] snapshots newer than [7] days.',
    )
    expect(policySentence(MANUAL)).toBe(
      'Keep the newest [50] snapshots [or] snapshots newer than [] days.',
    )
  })

  it('offers and and or, in the order of the sentence', async () => {
    app = await openGame()
    const options = [...(inSection(rule(AUTO)).element as HTMLSelectElement).options].map(
      (o) => o.text,
    )
    expect(options).toEqual(['and', 'or'])
  })

  it('says that an empty number is no limit, and that the newest snapshot is never deleted', async () => {
    app = await openGame()
    const content = section().textContent ?? ''
    expect(content.match(/Leave a number empty for no limit/g)).toHaveLength(2)
    expect(content).toContain('The newest snapshot of a game is never deleted')
    expect(content).toContain('With or, a snapshot stays when either limit keeps it')
    expect(content).toContain('With and, it stays only when both do')
  })

  it('says that the manual policy covers the Before restore snapshots, and when a change applies', async () => {
    app = await openGame()
    expect(section().textContent).toContain('This also covers the Before restore snapshots')
    expect(section().textContent).toContain(
      'A change applies after the next snapshot, or in the daily cleanup',
    )
  })
})

describe('saving', () => {
  it('sends no command when nothing changed, and says so', async () => {
    app = await openGame()
    await save()
    expect(commands.backupsConfigUpdate).not.toHaveBeenCalled()
    expect(statuses(section())).toEqual(['The settings are saved.'])
  })

  it('sends only what changed, with patch semantics: the other fields are left out', async () => {
    app = await openGame()
    updateGives({ auto_enabled: true, min_session_minutes: 20 })
    await inSection(MINUTES).setValue('20')
    autoBox().checked = true
    autoBox().dispatchEvent(new Event('change'))
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledTimes(1)
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', {
      auto_enabled: true,
      min_session_minutes: 20,
    })
    expect(statuses(section())).toEqual(['The settings are saved.'])
    expect(sectionAlerts()).toEqual([])
  })

  it('sends the globs as lists, one entry for each line, and null for an empty box', async () => {
    app = await openGame(backupConfig({ exclude_globs: ['cache/**'] }))
    updateGives({ include_globs: ['*.sav', 'profile/**'], exclude_globs: null })
    await inSection(INCLUDE).setValue('*.sav\n\n  profile/**  \n')
    await inSection(EXCLUDE).setValue('')
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', {
      include_globs: ['*.sav', 'profile/**'],
      exclude_globs: null,
    })
  })

  it('sends null for a limit that the user emptied, and the number for one that is set', async () => {
    app = await openGame()
    updateGives({ auto_keep_days: null, auto_keep_last: 5, manual_keep_days: 90 })
    await inSection(days(AUTO)).setValue('')
    await inSection(last(AUTO)).setValue('5')
    await inSection(days(MANUAL)).setValue('90')
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', {
      auto_keep_days: null,
      auto_keep_last: 5,
      manual_keep_days: 90,
    })
  })

  it('sends a changed rule', async () => {
    app = await openGame()
    updateGives({ manual_keep_rule: 'and' })
    await inSection(rule(MANUAL)).setValue('and')
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', { manual_keep_rule: 'and' })
  })

  it('shows what the core stored, and puts the focus on the button again', async () => {
    app = await openGame()
    // The core may normalise the globs, so the form follows its answer.
    updateGives({ min_session_minutes: 20, include_globs: ['a'] })
    await inSection(MINUTES).setValue('20')
    await inSection(INCLUDE).setValue(' a ')
    await save()
    expect((inSection(INCLUDE).element as HTMLTextAreaElement).value).toBe('a')
    expect(document.activeElement).toBe(sectionButton(SAVE).element)
  })

  it('keeps what the user typed when the user says no to the native question about a stricter retention', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(ok({ outcome: 'declined' }))
    await inSection(last(MANUAL)).setValue('1')
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', { manual_keep_last: 1 })
    expect((inSection(last(MANUAL)).element as HTMLInputElement).value).toBe('1')
    expect(statuses(section())).toEqual([
      'Nothing was changed. The values above are not saved yet.',
    ])
    expect(sectionAlerts()).toEqual([])
    expect(document.activeElement).toBe(sectionButton(SAVE).element)

    // The next Save sends the same change again, and the core asks again.
    updateGives({ manual_keep_last: 1 })
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledTimes(2)
    expect(commands.backupsConfigUpdate).toHaveBeenLastCalledWith('g1', { manual_keep_last: 1 })
    expect(statuses(section())).toEqual(['The settings are saved.'])
  })

  it('hides the line about a declined change at the next edit', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(ok({ outcome: 'declined' }))
    await inSection(last(MANUAL)).setValue('1')
    await save()
    await inSection(last(MANUAL)).setValue('2')
    expect(statuses(section())).toEqual([])
  })

  it('hides the saved line at the next edit', async () => {
    app = await openGame()
    await save()
    expect(statuses(section())).toEqual(['The settings are saved.'])
    await inSection(MINUTES).setValue('61')
    expect(statuses(section())).toEqual([])
  })

  it('disables the button while it saves, and a second click does nothing', async () => {
    app = await openGame()
    const pending = deferred<unknown>()
    commands.backupsConfigUpdate.mockReturnValue(pending.promise)
    await inSection(MINUTES).setValue('20')
    await sectionButton(SAVE).trigger('click')
    expect(isDisabled(sectionButton(SAVE))).toBe(true)
    await sectionButton(SAVE).trigger('click')
    expect(commands.backupsConfigUpdate).toHaveBeenCalledTimes(1)
    pending.resolve(ok(updated(backupConfig({ min_session_minutes: 20 }))))
    await flushPromises()
    expect(isDisabled(sectionButton(SAVE))).toBe(false)
  })

  it('is off while a snapshot of the game runs', async () => {
    app = await openGame()
    emit('backup-progress', progressEvent())
    await flushPromises()
    expect(isDisabled(sectionButton(SAVE))).toBe(true)
  })
})

describe('a value that is wrong', () => {
  it.each([
    ['minutes over the limit', MINUTES, '1441', '0 to 1440'],
    ['minutes below zero', MINUTES, '-1', '0 to 1440'],
    ['minutes with a fraction', MINUTES, '1.5', '0 to 1440'],
    ['no minutes', MINUTES, '', '0 to 1440'],
    ['an automatic count of 0', last(AUTO), '0', '1 to 1000'],
    ['an automatic count over the limit', last(AUTO), '1001', '1 to 1000'],
    ['automatic days over the limit', days(AUTO), '3651', '1 to 3650'],
    ['a manual count of 0', last(MANUAL), '0', '1 to 1000'],
    ['manual days of 0', days(MANUAL), '0', '1 to 3650'],
  ])(
    '%s is refused by the page, with a message that names the field',
    async (_, label, value, range) => {
      app = await openGame()
      await inSection(label).setValue(value)
      await save()
      expect(commands.backupsConfigUpdate).not.toHaveBeenCalled()
      expect(sectionAlerts()).toHaveLength(1)
      expect(sectionAlerts()[0]).toContain(range)
      const box = inSection(label).element
      expect(box.getAttribute('aria-invalid')).toBe('true')
      expect(document.activeElement).toBe(box)
      expect(box.getAttribute('aria-describedby')).not.toBeNull()
    },
  )

  it('is checked again by every save, and the message goes when the value is right', async () => {
    app = await openGame()
    await inSection(MINUTES).setValue('1441')
    await save()
    expect(sectionAlerts()).toHaveLength(1)
    updateGives({ min_session_minutes: 30 })
    await inSection(MINUTES).setValue('30')
    await save()
    expect(sectionAlerts()).toEqual([])
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', { min_session_minutes: 30 })
  })
})

describe('a refusal of the core', () => {
  it.each([
    ['include_globs', INCLUDE, 'A pattern is not a valid glob'],
    ['exclude_globs', EXCLUDE, 'A pattern cannot contain a .. segment'],
  ])(
    'about %s shows its message under the box, and keeps what the user typed',
    async (name, label, message) => {
      app = await openGame()
      commands.backupsConfigUpdate.mockResolvedValue(
        fail('validation.invalid', message, { field: name }),
      )
      await inSection(label).setValue('[')
      await save()
      expect(sectionAlerts()).toEqual([`${message}.`])
      const box = inSection(label).element as HTMLTextAreaElement
      expect(box.value).toBe('[')
      expect(box.getAttribute('aria-invalid')).toBe('true')
      expect(document.activeElement).toBe(box)
      expect(statuses(section())).toEqual([])
    },
  )

  it('about a retention field shows its message under that field', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(
      fail('validation.invalid', 'The value must be from 1 to 1000', { field: 'manual_keep_last' }),
    )
    await inSection(last(MANUAL)).setValue('5')
    await save()
    expect(sectionAlerts()).toEqual(['The value must be from 1 to 1000.'])
    expect(inSection(last(MANUAL)).element.getAttribute('aria-invalid')).toBe('true')
    expect(inSection(last(AUTO)).element.getAttribute('aria-invalid')).toBe('false')
  })

  it('about an unknown field shows the message for the whole form', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(
      fail('validation.invalid', 'Something else is wrong', { field: 'other' }),
    )
    await inSection(MINUTES).setValue('20')
    await save()
    expect(sectionAlerts()).toEqual(['Something else is wrong.'])
  })

  it('that the game has no config any more shows a message and loads again', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(fail('backups.no_config', 'No config'))
    commands.backupsConfigGet.mockResolvedValue(ok(null))
    await inSection(MINUTES).setValue('20')
    await save()
    expect(commands.backupsConfigGet).toHaveBeenCalledTimes(2)
    // The form is gone: the section offers the folder again.
    expect(sectionButton('Choose folder…')).toBeDefined()
  })

  it('shows another failure with a lead-in', async () => {
    app = await openGame()
    commands.backupsConfigUpdate.mockResolvedValue(fail('internal.database', 'Database error'))
    await inSection(MINUTES).setValue('20')
    await save()
    expect(sectionAlerts()).toEqual(['The settings could not be saved. Database error'])
  })
})

describe('a change of the stored config while the form is open', () => {
  it('fills a form that the user did not touch', async () => {
    app = await openGame()
    commands.backupsConfigGet.mockResolvedValue(ok(backupConfig({ min_session_minutes: 90 })))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect((inSection(MINUTES).element as HTMLInputElement).value).toBe('90')
  })

  it('keeps the edits of the user, and sends only their own changes', async () => {
    app = await openGame()
    await inSection(INCLUDE).setValue('*.sav')
    commands.backupsConfigGet.mockResolvedValue(ok(backupConfig({ min_session_minutes: 90 })))
    emit('backups-changed', { game_id: 'g1' })
    await flushPromises()
    expect((inSection(INCLUDE).element as HTMLTextAreaElement).value).toBe('*.sav')
    updateGives({ include_globs: ['*.sav'], min_session_minutes: 90 })
    await save()
    expect(commands.backupsConfigUpdate).toHaveBeenCalledWith('g1', { include_globs: ['*.sav'] })
  })
})
