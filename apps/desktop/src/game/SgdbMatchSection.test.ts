import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { commands, fail, ok, resetCore } from '../test/core'
import { alerts, button, field, hasButton, text } from '../test/dom'
import { detail } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))
vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

const HADES = { id: 1145, name: 'Hades', year: 2020, verified: true }
const HADES_2 = { id: 99, name: 'Hades II', year: 2025, verified: false }
const OLD_HADES = { id: 7, name: 'Hades (Demo)', year: null, verified: false }

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(() => {
  resetCore()
  commands.assetsSgdbSearch.mockResolvedValue(ok([HADES, HADES_2, OLD_HADES]))
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
})

async function open(game = detail({ name: 'Hades' }), key = true): Promise<void> {
  commands.gamesGet.mockResolvedValue(ok(game))
  commands.secretsSgdbKeyStatus.mockResolvedValue(
    ok({ set: key, storage: key ? ('keyring' as const) : null }),
  )
  app = await mountApp('/games/g1')
}

const match = (): HTMLElement | null =>
  document.querySelector('[aria-labelledby="sgdb-match-title"]')
const matchText = (): string => text(match()!)

async function search(term?: string): Promise<void> {
  if (term !== undefined) await field('Search SteamGridDB').setValue(term)
  await button('Search').trigger('click')
  await flushPromises()
}

const WARNING = 'A wrong match attaches this game to the wrong game’s shared stats later.'

describe('without an API key', () => {
  it('is not on the page, and nothing asks SteamGridDB', async () => {
    await open(detail(), false)
    expect(match()).toBeNull()
    expect(hasButton('Search')).toBe(false)
    expect(commands.assetsSgdbSearch).not.toHaveBeenCalled()
  })

  it('stays hidden when the key status cannot be read', async () => {
    commands.gamesGet.mockResolvedValue(ok(detail()))
    commands.secretsSgdbKeyStatus.mockResolvedValue(fail('secrets.unavailable', 'No keyring'))
    app = await mountApp('/games/g1')
    expect(match()).toBeNull()
  })
})

describe('the current match', () => {
  it('says that a game has none, and that a name search does not make one', async () => {
    await open(detail({ sgdb_id: null }))
    expect(matchText()).toContain('This game has no SteamGridDB match.')
    expect(matchText()).toContain('does not save it as the match')
    expect(hasButton('Remove match')).toBe(false)
  })

  it('shows the ID of a matched game and removes it with null', async () => {
    await open(detail({ sgdb_id: 1145 }))
    expect(matchText()).toContain('Matched to SteamGridDB game 1145.')
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail()))
    await button('Remove match').trigger('click')
    await flushPromises()
    expect(commands.assetsSetSgdbId).toHaveBeenCalledWith('g1', null)
    expect(matchText()).toContain('Removed the match.')
  })

  it('shows a failed removal', async () => {
    await open(detail({ sgdb_id: 1145 }))
    commands.assetsSetSgdbId.mockResolvedValue(fail('internal.database', 'Database error'))
    await button('Remove match').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The match could not be removed. Database error'])
  })
})

describe('searching', () => {
  it('searches for the game name when the user asks, not before', async () => {
    await open(detail({ name: 'Hades' }))
    expect(commands.assetsSgdbSearch).not.toHaveBeenCalled()
    expect((field('Search SteamGridDB').element as HTMLInputElement).value).toBe('Hades')
    await search()
    expect(commands.assetsSgdbSearch).toHaveBeenCalledTimes(1)
    expect(commands.assetsSgdbSearch).toHaveBeenCalledWith('Hades')
  })

  it('searches for what the user typed, with Enter too', async () => {
    await open()
    await field('Search SteamGridDB').setValue('Hades II')
    await match()!
      .querySelector('form')!
      .dispatchEvent(new Event('submit', { cancelable: true }))
    await flushPromises()
    expect(commands.assetsSgdbSearch).toHaveBeenCalledWith('Hades II')
  })

  it('lists name, release year and the verified flag of each result', async () => {
    await open()
    await search()
    const rows = [...match()!.querySelectorAll('li')].map((li) => ({
      name: li.querySelector('strong')?.textContent,
      tags: [...li.querySelectorAll('.tag')].map((tag) => tag.textContent),
      action: li.querySelector('button')?.getAttribute('aria-label'),
    }))
    expect(rows).toEqual([
      { name: 'Hades', tags: ['2020', 'Verified'], action: 'Choose Hades (2020)' },
      { name: 'Hades II', tags: ['2025'], action: 'Choose Hades II (2025)' },
      { name: 'Hades (Demo)', tags: [], action: 'Choose Hades (Demo)' },
    ])
  })

  it('says when there is no result', async () => {
    await open()
    commands.assetsSgdbSearch.mockResolvedValue(ok([]))
    await search('nothing like it')
    expect(matchText()).toContain('SteamGridDB found no game with this name.')
  })

  it('shows what the user can do about a failed search', async () => {
    await open()
    commands.assetsSgdbSearch.mockResolvedValue(fail('sgdb.unauthorized', 'rejected'))
    await search()
    expect(alerts()).toEqual(['SteamGridDB did not accept the API key. Check it in Settings.'])
  })

  it('shows the core message for a search term it refuses', async () => {
    await open()
    commands.assetsSgdbSearch.mockResolvedValue(
      fail('sgdb.invalid_input', 'The search term is empty'),
    )
    await search('   ')
    expect(alerts()).toEqual(['The search term is empty'])
  })

  it('limits the search term the way the core does', async () => {
    await open()
    expect(field('Search SteamGridDB').attributes('maxlength')).toBe('100')
  })
})

/** Searches, then clicks Choose on the result with this name. */
async function choose(name: string): Promise<void> {
  await search()
  await button(`Choose ${name}`).trigger('click')
  await flushPromises()
}

describe('choosing a match', () => {
  it('shows the wrong-pick warning before it applies anything', async () => {
    await open()
    await choose('Hades (2020)')
    expect(matchText()).toContain('Use Hades (2020) as the SteamGridDB match for “Hades”?')
    expect(matchText()).toContain(WARNING)
    expect(commands.assetsSetSgdbId).not.toHaveBeenCalled()
    expect(commands.assetsRefresh).not.toHaveBeenCalled()
    // The safe next step has the focus.
    expect(document.activeElement).toBe(button('Confirm match').element)
  })

  it('applies the match after the confirmation, then downloads its images', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail({ sgdb_id: 1145 })))
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: true, hero_updated: true }))
    await choose('Hades (2020)')
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(commands.assetsSetSgdbId).toHaveBeenCalledWith('g1', 1145)
    expect(commands.assetsRefresh).toHaveBeenCalledWith('g1', 'sgdb_full')
    expect(matchText()).toContain('Matched to Hades (2020). Updated the images from SteamGridDB.')
    expect(matchText()).not.toContain(WARNING)
    expect(hasButton('Confirm match')).toBe(false)
    expect(alerts()).toEqual([])
  })

  it('applies the match alone when the user turns the download off', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail({ sgdb_id: 99 })))
    await choose('Hades II (2025)')
    await field('Also download its icon and hero image').setValue(false)
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(commands.assetsSetSgdbId).toHaveBeenCalledWith('g1', 99)
    expect(commands.assetsRefresh).not.toHaveBeenCalled()
    expect(matchText()).toContain('Matched to Hades II (2025).')
  })

  it('writes a result with no year by its name', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail({ sgdb_id: 7 })))
    await choose('Hades (Demo)')
    expect(matchText()).toContain('Use Hades (Demo) as the SteamGridDB match')
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(commands.assetsSetSgdbId).toHaveBeenCalledWith('g1', 7)
  })

  it('changes nothing when the user chooses another', async () => {
    await open()
    await choose('Hades (2020)')
    await button('Choose another').trigger('click')
    expect(hasButton('Confirm match')).toBe(false)
    expect(matchText()).not.toContain(WARNING)
    expect(commands.assetsSetSgdbId).not.toHaveBeenCalled()
    // The results are still there to pick from.
    expect(hasButton('Choose Hades II (2025)')).toBe(true)
  })

  it('asks again for the next pick', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail()))
    await choose('Hades (2020)')
    await button('Choose Hades II (2025)').trigger('click')
    await flushPromises()
    expect(matchText()).toContain('Use Hades II (2025) as the SteamGridDB match')
    expect(commands.assetsSetSgdbId).not.toHaveBeenCalled()
  })

  it('names the game that already has the match, and keeps the choice open', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(
      fail('game.conflict', '"Hades (copy)" is already this SteamGridDB game', { id: 'g2' }),
    )
    await choose('Hades (2020)')
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['"Hades (copy)" is already this SteamGridDB game'])
    expect(commands.assetsRefresh).not.toHaveBeenCalled()
    expect(hasButton('Confirm match')).toBe(true)
  })

  it('keeps the saved match and says so when the images cannot be downloaded', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail({ sgdb_id: 1145 })))
    commands.assetsRefresh.mockResolvedValue(fail('sgdb.network', 'no network'))
    await choose('Hades (2020)')
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([
      'The match is saved, but the images could not be downloaded. GTT could not connect to SteamGridDB. Check your connection and try again.',
    ])
    expect(matchText()).toContain('Matched to Hades (2020).')
  })

  it('reloads the game after a match, so the page shows its ID', async () => {
    await open()
    commands.assetsSetSgdbId.mockResolvedValue(ok(detail({ sgdb_id: 1145 })))
    commands.assetsRefresh.mockResolvedValue(ok({ icon_updated: false, hero_updated: false }))
    commands.gamesGet.mockClear()
    commands.gamesGet.mockResolvedValue(ok(detail({ sgdb_id: 1145 })))
    await choose('Hades (2020)')
    await button('Confirm match').trigger('click')
    await flushPromises()
    expect(commands.gamesGet).toHaveBeenCalledWith('g1')
    expect(matchText()).toContain('Matched to SteamGridDB game 1145.')
  })
})
