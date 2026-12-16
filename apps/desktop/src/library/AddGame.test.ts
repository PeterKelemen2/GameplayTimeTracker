import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, link, text } from '../test/dom'
import { commands, fail, ok, resetCore } from '../test/core'
import { detail, game } from '../test/fixtures'

vi.mock('../bindings', () => import('../test/core'))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(async () => {
  resetCore()
  app = await mountApp('/')
})
afterEach(() => {
  app.wrapper.unmount()
  resetStores()
})

const addGame = async () => {
  await button('Add game').trigger('click')
  await flushPromises()
}

describe('adding a game', () => {
  it('asks the core to pick a file and add the game, and says what was added', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(ok(detail({ id: 'g7', name: 'Hades' })))
    const loadsBefore = commands.gamesList.mock.calls.length

    await addGame()

    expect(commands.gamesAddViaPicker).toHaveBeenCalledTimes(1)
    expect(commands.gamesAddViaPicker).toHaveBeenCalledWith() // No path: the core opens the picker.
    expect(alerts()).toEqual([])
    expect(text()).toContain('Added “Hades”.')
    expect(link('Open it').attributes('href')).toBe('/games/g7')
    expect(commands.gamesList.mock.calls.length).toBeGreaterThan(loadsBefore)
  })

  it('shows the new game in the library', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(ok(detail({ id: 'g7', name: 'Hades' })))
    commands.gamesList.mockResolvedValue(ok([game({ id: 'g7', name: 'Hades' })]))
    await addGame()
    expect(app.wrapper.findAll('a.card')).toHaveLength(1)
  })

  it('does nothing when the user closes the picker', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(ok(null))
    const loadsBefore = commands.gamesList.mock.calls.length
    await addGame()
    expect(alerts()).toEqual([])
    expect(text()).not.toContain('Added')
    expect(commands.gamesList.mock.calls.length).toBe(loadsBefore)
    expect(button('Add game').attributes('disabled')).toBeUndefined()
  })

  it('opens the picker once while it is open', async () => {
    let close!: (result: ReturnType<typeof ok>) => void
    commands.gamesAddViaPicker.mockReturnValue(new Promise((resolve) => (close = resolve)))
    await button('Add game').trigger('click')
    expect(button('Add game').attributes('disabled')).toBeDefined()
    await button('Add game').trigger('click')
    expect(commands.gamesAddViaPicker).toHaveBeenCalledTimes(1)
    close(ok(null))
    await flushPromises()
    expect(button('Add game').attributes('disabled')).toBeUndefined()
  })

  it('clears the earlier message when the next attempt starts', async () => {
    commands.gamesAddViaPicker.mockResolvedValueOnce(fail('validation.invalid', 'Not a program'))
    await addGame()
    expect(alerts()).toHaveLength(1)
    commands.gamesAddViaPicker.mockResolvedValue(ok(null))
    await addGame()
    expect(alerts()).toEqual([])
  })
})

describe('errors of adding a game', () => {
  it('shows the message of validation.invalid, in an alert', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(
      fail('validation.invalid', 'The file is not a program', { field: 'path' }),
    )
    await addGame()
    expect(alerts()).toEqual(['This file cannot be added. The file is not a program'])
  })

  it('names the existing game for game.conflict', async () => {
    app.wrapper.unmount()
    resetStores()
    commands.gamesList.mockResolvedValue(ok([game({ id: 'g1', name: 'Hades' })]))
    app = await mountApp('/')
    commands.gamesAddViaPicker.mockResolvedValue(
      fail('game.conflict', 'A game with this program exists', { id: 'g1' }),
    )
    await addGame()
    expect(alerts()).toEqual(['“Hades” in your library already starts this program.'])
  })

  it('still reads well when game.conflict has no details, or an unknown game', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(fail('game.conflict', 'Taken'))
    await addGame()
    expect(alerts()).toEqual(['A game in your library already starts this program.'])

    commands.gamesAddViaPicker.mockResolvedValue(fail('game.conflict', 'Taken', { id: 'zzz' }))
    await addGame()
    expect(alerts()).toEqual(['A game in your library already starts this program.'])
  })

  it('gives a generic text with the message for any other code', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(fail('internal.database', 'Database error'))
    await addGame()
    expect(alerts()).toEqual(['The game could not be added. Database error'])
  })

  it('does not decide on the message: the same text with another code is not a conflict', async () => {
    commands.gamesAddViaPicker.mockResolvedValue(fail('something.else', 'game.conflict'))
    await addGame()
    expect(alerts()).toEqual(['The game could not be added. game.conflict'])
  })

  it('reports a failure of the bridge itself', async () => {
    commands.gamesAddViaPicker.mockRejectedValue(new TypeError('no bridge'))
    await addGame()
    expect(alerts()).toEqual(['The game could not be added. no bridge'])
  })
})
