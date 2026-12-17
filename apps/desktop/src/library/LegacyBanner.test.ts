import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ShortcutOutcome } from '../bindings'
import { resetStores } from '../stores'
import { detection, importedGame, legacySummary } from '../transfer/fixtures'
import { mountApp } from '../test/app'
import { commands, fail, ok, resetCore } from '../test/core'
import { deferred } from '../test/deferred'
import { alerts, button, hasButton, link, text } from '../test/dom'
import { game } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

let app: Awaited<ReturnType<typeof mountApp>> | undefined

async function open(path = '/'): Promise<void> {
  app = await mountApp(path)
  await flushPromises()
}

beforeEach(() => {
  resetCore()
  commands.legacyDetect.mockResolvedValue(ok(detection()))
  commands.legacyImportDetected.mockResolvedValue(ok({ outcome: 'declined' }))
  commands.legacyOfferDismiss.mockResolvedValue(ok(null))
})
afterEach(() => {
  app?.wrapper.unmount()
  app = undefined
  resetStores()
  vi.restoreAllMocks()
})

const imported = (summary = legacySummary(), startup_shortcut: ShortcutOutcome = 'none') =>
  ok({ outcome: 'imported' as const, summary, startup_shortcut })

const statuses = (): string[] =>
  [...document.querySelectorAll('[role="status"]')].map((s) =>
    (s.textContent ?? '').replace(/\s+/g, ' ').trim(),
  )

/** The banner, which is the one region that says Gameplay Time Tracker 2 data was found. */
const banner = (): HTMLElement | null => document.querySelector('.legacy__offer')

describe('the offer on the library', () => {
  it('asks the core once when the library opens, and shows the games and playtime found', async () => {
    await open()
    expect(commands.legacyDetect).toHaveBeenCalledTimes(1)
    expect(commands.legacyDetect).toHaveBeenCalledWith()
    expect(banner()).not.toBeNull()
    expect(text(banner()!)).toContain(
      'Gameplay Time Tracker 2 data found: 12 games, 345 h 20 m of playtime.',
    )
    expect(hasButton('Import…')).toBe(true)
    expect(hasButton('Not now')).toBe(true)
    // Nothing runs before the user decides.
    expect(commands.legacyImportDetected).not.toHaveBeenCalled()
    expect(commands.legacyOfferDismiss).not.toHaveBeenCalled()
  })

  it('says 1 game for one game', async () => {
    commands.legacyDetect.mockResolvedValue(
      ok(detection({ games: 1, total_seconds: 90 * 60, has_settings: false })),
    )
    await open()
    expect(text(banner()!)).toContain('found: 1 game, 1 h 30 m of playtime.')
    expect(text(banner()!)).not.toContain('settings and themes')
  })

  it('says that the settings and themes come too, and that the core asks first', async () => {
    await open()
    expect(text(banner()!)).toContain('Importing also brings your settings and themes.')
    expect(text(banner()!)).toContain('GTT asks you to confirm before it imports anything.')
  })

  it('is a labelled region, so a screen reader finds it', async () => {
    await open()
    const region = banner()!
    expect(region.tagName).toBe('SECTION')
    expect(
      document.getElementById(region.getAttribute('aria-labelledby') ?? '')?.textContent,
    ).toContain('Gameplay Time Tracker 2 data found')
  })

  it('shows the banner on an empty library too', async () => {
    commands.gamesList.mockResolvedValue(ok([]))
    await open()
    expect(text()).toContain('No games yet')
    expect(banner()).not.toBeNull()
  })

  it('shows the banner above the games', async () => {
    commands.gamesList.mockResolvedValue(ok([game({ name: 'Hades' })]))
    await open()
    expect(banner()).not.toBeNull()
    expect(text()).toContain('Hades')
  })

  it('shows no banner when the core finds nothing (always the case on Linux)', async () => {
    commands.legacyDetect.mockResolvedValue(ok(null))
    await open()
    expect(commands.legacyDetect).toHaveBeenCalledTimes(1)
    expect(banner()).toBeNull()
    expect(hasButton('Not now')).toBe(false)
    expect(text()).not.toContain('Gameplay Time Tracker 2')
  })

  it('shows no banner when the import ran already', async () => {
    commands.legacyDetect.mockResolvedValue(
      ok(detection({ show_offer: false, imported_at: 1_700_000_000_000 })),
    )
    await open()
    expect(banner()).toBeNull()
  })

  it('shows no banner when the user said Not now before', async () => {
    commands.legacyDetect.mockResolvedValue(
      ok(detection({ show_offer: false, offer_dismissed_at: 1_700_000_000_000 })),
    )
    await open()
    expect(banner()).toBeNull()
  })

  it('shows no banner, and no error, when the check fails', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {})
    commands.legacyDetect.mockResolvedValue(fail('internal.database', 'The database failed'))
    await open()
    expect(banner()).toBeNull()
    expect(alerts()).toEqual([])
    expect(log).toHaveBeenCalledTimes(1)
  })

  it('does not ask on other pages', async () => {
    await open('/settings')
    expect(commands.legacyDetect).not.toHaveBeenCalled()
    expect(banner()).toBeNull()
  })

  it("asks again when the library opens again, so a dismissal or an import is the core's to remember", async () => {
    await open()
    commands.legacyDetect.mockResolvedValue(
      ok(detection({ show_offer: false, offer_dismissed_at: 1_700_000_000_000 })),
    )
    await link('Settings').trigger('click')
    await flushPromises()
    await app!.router.push('library')
    await flushPromises()
    expect(commands.legacyDetect).toHaveBeenCalledTimes(2)
    expect(banner()).toBeNull()
  })

  it('shows a different sentence when the files are not from version 2.0.0', async () => {
    commands.legacyDetect.mockResolvedValue(
      ok(detection({ supported: false, games: 0, total_seconds: 0 })),
    )
    await open()
    const content = text(banner()!)
    expect(content).toContain('not in the format of version 2.0.0, so GTT cannot read it yet.')
    expect(content).not.toContain('0 games')
    expect(hasButton('Import…')).toBe(true)
  })
})

describe('Import…', () => {
  it('imports from the default location through the core, and sends nothing', async () => {
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.legacyImportDetected).toHaveBeenCalledTimes(1)
    expect(commands.legacyImportDetected).toHaveBeenCalledWith()
    expect(commands.legacyImportViaPicker).not.toHaveBeenCalled()
  })

  it('shows the summary, and hides the banner', async () => {
    commands.legacyImportDetected.mockResolvedValue(
      imported(
        legacySummary({
          games: [importedGame({ name: 'Hades', total_seconds: 3600 }), importedGame({ id: 'g2' })],
          backup_configs_added: 1,
          remote_password_left_behind: true,
        }),
        'deleted',
      ),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(banner()).toBeNull()
    expect(hasButton('Not now')).toBe(false)
    expect(statuses()).toEqual(['Imported 2 games, with 13 h 5 m of playtime in all.'])
    const content = text()
    expect(content).toContain('Import from Gameplay Time Tracker 2 finished')
    expect(content).toContain('1 game got save backup settings from the save folders of v2.')
    expect(content).toContain('v2 stored an SFTP password in its settings.json.')
    expect(content).toContain(
      'You deleted the shortcut that starts Gameplay Time Tracker 2 at login.',
    )
    expect(alerts()).toEqual([])
    // The title is a heading of level 2, under the page's level 1.
    expect(document.querySelector('h2')?.textContent).toBe(
      'Import from Gameplay Time Tracker 2 finished',
    )
  })

  it('moves the focus to the summary title', async () => {
    commands.legacyImportDetected.mockResolvedValue(imported())
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(document.activeElement).toBe(document.querySelector('h2'))
  })

  it('loads the games and the settings again', async () => {
    commands.legacyImportDetected.mockResolvedValue(imported())
    await open()
    const games = commands.gamesList.mock.calls.length
    const settings = commands.settingsGetAll.mock.calls.length
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.gamesList.mock.calls.length).toBeGreaterThan(games)
    expect(commands.settingsGetAll.mock.calls.length).toBeGreaterThan(settings)
  })

  it('does not ask the core again after an import: the banner stays hidden', async () => {
    commands.legacyImportDetected.mockResolvedValue(imported())
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.legacyDetect).toHaveBeenCalledTimes(1)
    expect(banner()).toBeNull()
  })

  it('closes the summary with Close, and the focus goes to the page heading', async () => {
    commands.legacyImportDetected.mockResolvedValue(imported())
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    await button('Close').trigger('click')
    await flushPromises()
    expect(text()).not.toContain('finished')
    expect(banner()).toBeNull()
    expect(document.activeElement).toBe(document.querySelector('h1'))
  })

  it('keeps the banner when the user declines the confirmation, and shows nothing else', async () => {
    commands.legacyImportDetected.mockResolvedValue(ok({ outcome: 'declined' }))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(banner()).not.toBeNull()
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
    expect(button('Import…').attributes('disabled')).toBeUndefined()
    expect(button('Not now').attributes('disabled')).toBeUndefined()
    expect(document.activeElement).toBe(button('Import…').element)
    // The decline did not dismiss the offer.
    expect(commands.legacyOfferDismiss).not.toHaveBeenCalled()
  })

  it('can import after a decline', async () => {
    commands.legacyImportDetected.mockResolvedValueOnce(ok({ outcome: 'declined' }))
    commands.legacyImportDetected.mockResolvedValueOnce(imported())
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(commands.legacyImportDetected).toHaveBeenCalledTimes(2)
    expect(banner()).toBeNull()
    expect(text()).toContain('finished')
  })

  it('shows an error in plain words, and keeps the banner', async () => {
    commands.legacyImportDetected.mockResolvedValue(fail('legacy.damaged', 'data.json is damaged'))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['data.json is damaged: it is not valid JSON. GTT imported nothing.'])
    expect(banner()).not.toBeNull()
    expect(button('Import…').attributes('disabled')).toBeUndefined()
  })

  it('says where to go when the files are not there any more', async () => {
    commands.legacyImportDetected.mockResolvedValue(fail('legacy.not_found', 'not found'))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'GTT cannot find the data.json of Gameplay Time Tracker 2 any more. Use Import from Gameplay Time Tracker 2 in Settings to choose its folder.',
    ])
  })

  it('shows the unsupported version message with the release page as text', async () => {
    const url = 'https://example.test/releases/tag/v2.0.0'
    commands.legacyImportDetected.mockResolvedValue(
      fail('legacy.unsupported_version', 'x', { release_url: url }),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    // The message and the address are two paragraphs of one alert.
    const paragraphs = [...document.querySelectorAll('[role="alert"] p')].map((p) =>
      (p.textContent ?? '').trim(),
    )
    expect(paragraphs).toEqual([
      'This data was not created by Gameplay Time Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import again.',
      `Release page: ${url}`,
    ])
    expect(document.querySelectorAll('main a[href^="http"]')).toHaveLength(0)
    expect(banner()).not.toBeNull()
  })

  it('opens the release page through its link ID, never through the address in the details', async () => {
    commands.legacyImportDetected.mockResolvedValue(
      fail('legacy.unsupported_version', 'x', { release_url: 'https://example.test/other' }),
    )
    commands.linksOpen.mockResolvedValue(ok(true))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    const alert = document.querySelector<HTMLElement>('[role="alert"]')!
    await button('Open the release page', alert).trigger('click')
    await flushPromises()
    expect(commands.linksOpen).toHaveBeenCalledTimes(1)
    expect(commands.linksOpen).toHaveBeenCalledWith('release_v2')
  })

  it('offers no release page for other errors', async () => {
    commands.legacyImportDetected.mockResolvedValue(fail('legacy.damaged', 'x'))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(hasButton('Open the release page')).toBe(false)
  })

  it('shows the backup failure, and that nothing was imported', async () => {
    commands.legacyImportDetected.mockResolvedValue(
      fail('transfer.backup_failed', 'The database could not be backed up'),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'GTT could not make a backup of its database first, so it imported nothing. Your data is unchanged.',
    ])
  })

  it('clears the error when the user tries again', async () => {
    commands.legacyImportDetected.mockResolvedValueOnce(fail('legacy.damaged', 'x'))
    commands.legacyImportDetected.mockResolvedValueOnce(ok({ outcome: 'declined' }))
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toHaveLength(1)
    await button('Import…').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
  })

  it('disables both buttons while it runs, and starts it only once', async () => {
    const pending = deferred()
    commands.legacyImportDetected.mockReturnValue(pending.promise)
    await open()
    // Two clicks before the page can draw the disabled button, then a third on Not now.
    void button('Import…').trigger('click')
    void button('Import…').trigger('click')
    void button('Not now').trigger('click')
    await flushPromises()
    expect(commands.legacyImportDetected).toHaveBeenCalledTimes(1)
    expect(commands.legacyOfferDismiss).not.toHaveBeenCalled()
    expect(button('Import…').attributes('disabled')).toBeDefined()
    expect(button('Not now').attributes('disabled')).toBeDefined()
    pending.resolve(ok({ outcome: 'declined' }))
    await flushPromises()
    expect(button('Import…').attributes('disabled')).toBeUndefined()
    expect(button('Not now').attributes('disabled')).toBeUndefined()
  })

  it('shows names from the files as text, never as markup', async () => {
    const hostile = '<img src=x onerror=alert(1)>'
    commands.legacyImportDetected.mockResolvedValue(
      imported(
        legacySummary({ games: [importedGame({ name: hostile })], themes_imported: [hostile] }),
      ),
    )
    await open()
    await button('Import…').trigger('click')
    await flushPromises()
    expect(document.querySelector('main img')).toBeNull()
    expect(text()).toContain(hostile)
  })
})

describe('Not now', () => {
  it('asks the core to remember, and hides the banner', async () => {
    await open()
    await button('Not now').trigger('click')
    await flushPromises()
    expect(commands.legacyOfferDismiss).toHaveBeenCalledTimes(1)
    expect(commands.legacyOfferDismiss).toHaveBeenCalledWith()
    expect(commands.legacyImportDetected).not.toHaveBeenCalled()
    expect(banner()).toBeNull()
    expect(statuses()).toEqual([])
    expect(alerts()).toEqual([])
  })

  it('moves the focus to the page heading, since the banner is gone', async () => {
    await open()
    await button('Not now').trigger('click')
    await flushPromises()
    expect(document.activeElement).toBe(document.querySelector('h1'))
  })

  it('keeps the banner and says so when the core cannot store it', async () => {
    commands.legacyOfferDismiss.mockResolvedValue(fail('internal.database', 'The database failed'))
    await open()
    await button('Not now').trigger('click')
    await flushPromises()
    expect(banner()).not.toBeNull()
    expect(alerts()).toEqual(['The offer could not be dismissed. The database failed'])
    expect(button('Not now').attributes('disabled')).toBeUndefined()
    expect(document.activeElement).toBe(button('Import…').element)
  })

  it('does not dismiss twice', async () => {
    const pending = deferred()
    commands.legacyOfferDismiss.mockReturnValue(pending.promise)
    await open()
    void button('Not now').trigger('click')
    void button('Not now').trigger('click')
    await flushPromises()
    expect(commands.legacyOfferDismiss).toHaveBeenCalledTimes(1)
    expect(button('Import…').attributes('disabled')).toBeDefined()
    pending.resolve(ok(null))
    await flushPromises()
    expect(banner()).toBeNull()
  })
})

describe('the library without the banner', () => {
  it('works as before while the check is on its way', async () => {
    const pending = deferred()
    commands.legacyDetect.mockReturnValue(pending.promise)
    commands.gamesList.mockResolvedValue(ok([game({ name: 'Hades' })]))
    await open()
    expect(text()).toContain('Hades')
    expect(banner()).toBeNull()
    pending.resolve(ok(detection()))
    await flushPromises()
    expect(banner()).not.toBeNull()
  })

  it('drops an answer that arrives after the library is closed', async () => {
    const pending = deferred()
    commands.legacyDetect.mockReturnValue(pending.promise)
    await open()
    await link('Settings').trigger('click')
    await flushPromises()
    pending.resolve(ok(detection()))
    await flushPromises()
    expect(banner()).toBeNull()
  })
})
