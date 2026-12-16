import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import type { Session } from '../models'
import { resetStores } from '../stores'
import { mountApp } from '../test/app'
import { alerts, button, hasButton, link, text } from '../test/dom'
import { commands, emit, fail, listenerCount, ok, resetCore } from '../test/core'
import { detail, endedSession, runningSession } from '../test/fixtures'
import { deferred } from '../test/deferred'
import { useTimeZone } from '../test/timezone'
import { localDateTimeFormatter } from './localTime'
import { SESSIONS_PAGE_SIZE } from './useSessions'

vi.mock('../bindings', () => import('../test/core'))

useTimeZone('America/New_York')

const NOW = Date.UTC(2026, 11, 15, 17, 0)
/** The page's own formatter, made when it is used: the time zone of a test is set before each test. */
const format = (epochMs: number): string => localDateTimeFormatter()(epochMs)
const deleteLabel = (session: Session) => `Delete session from ${format(session.started_at)}`
const rowOf = (session: Session): HTMLElement =>
  document.querySelector<HTMLElement>(`li[data-session-id="${session.id}"]`)!
const rows = () => [...document.querySelectorAll<HTMLElement>('li[data-session-id]')]
const focused = () => document.activeElement
const sectionHeading = () => document.getElementById('sessions-title')

const ended = (id: string, daysAgo: number, overrides: Partial<Session> = {}): Session =>
  endedSession({
    id,
    started_at: NOW - daysAgo * 86_400_000,
    ended_at: NOW - daysAgo * 86_400_000 + 3_600_000,
    ...overrides,
  })

/** A full page: 200 sessions, newest first, `first` days ago and one day apart. */
const page = (firstDay: number, count = SESSIONS_PAGE_SIZE): Session[] =>
  Array.from({ length: count }, (_, i) => ended(`p${firstDay + i}`, firstDay + i))

let app: Awaited<ReturnType<typeof mountApp>>
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] })
  vi.setSystemTime(NOW)
  resetCore()
  commands.gamesGet.mockResolvedValue(ok(detail()))
})
afterEach(() => {
  app?.wrapper.unmount()
  resetStores()
  vi.useRealTimers()
})
const open = async () => (app = await mountApp('/games/g1'))

describe('the session list', () => {
  it('asks the core for the first page of this game', async () => {
    await open()
    expect(commands.sessionsList).toHaveBeenCalledWith('g1', null)
  })

  it('shows a message while there is no session', async () => {
    await open()
    expect(text()).toContain('This game has no sessions yet.')
    expect(rows()).toHaveLength(0)
  })

  it('lists the sessions in the order that the core gives, with start, end, length and source', async () => {
    const newest = ended('a', 1, { source: 'tracked' })
    const middle = ended('b', 2, {
      source: 'manual',
      ended_at: NOW - 2 * 86_400_000 + 5400 * 1000,
    })
    const oldest = ended('c', 3, {
      source: 'imported',
      ended_at: NOW - 3 * 86_400_000 + 30_000,
    })
    commands.sessionsList.mockResolvedValue(ok([newest, middle, oldest]))
    await open()

    expect(rows().map((row) => row.dataset.sessionId)).toEqual(['a', 'b', 'c'])
    const first = rowOf(newest).textContent ?? ''
    expect(first).toContain('1 h 0 m')
    expect(first).toContain('Tracked')
    expect(first).toContain(`Start: ${format(newest.started_at)}`)
    expect(first).toContain(`End: ${format(newest.ended_at!)}`)
    expect(rowOf(middle).textContent).toContain('1 h 30 m')
    expect(rowOf(middle).textContent).toContain('Manual')
    // Under a minute reads "< 1 m", as everywhere else.
    expect(rowOf(oldest).textContent).toContain('< 1 m')
    expect(rowOf(oldest).textContent).toContain('Imported')
  })

  it('shows the times in the local zone, with the instant in the datetime attribute', async () => {
    const session = endedSession({
      id: 'z',
      started_at: Date.UTC(2026, 11, 14, 20, 0),
      ended_at: Date.UTC(2026, 11, 14, 21, 0),
    })
    commands.sessionsList.mockResolvedValue(ok([session]))
    await open()
    const [start, end] = [...rowOf(session).querySelectorAll('time')]
    // 20:00Z is 15:00 in New York in December.
    expect(start?.textContent).toBe(
      localDateTimeFormatter(undefined, 'America/New_York')(session.started_at),
    )
    expect(start?.getAttribute('datetime')).toBe('2026-12-14T20:00:00.000Z')
    expect(end?.getAttribute('datetime')).toBe('2026-12-14T21:00:00.000Z')
    expect(start?.textContent).toMatch(/3:00|15:00/)
    expect(end?.textContent).toMatch(/4:00|16:00/)
  })

  it('shows the running session first, marked, with a clock that counts up', async () => {
    const running = runningSession({ id: 'r', started_at: NOW - 65_000 })
    const older = ended('a', 1)
    commands.sessionsActive.mockResolvedValue(ok([running]))
    commands.sessionsList.mockResolvedValue(ok([running, older]))
    await open()

    expect(rows().map((row) => row.dataset.sessionId)).toEqual(['r', 'a'])
    const row = text(rowOf(running))
    expect(row).toContain('Playing 0:01:05')
    expect(row).toContain('Tracked')
    expect(row).toContain('Still running')
    vi.advanceTimersByTime(2000)
    await nextTick()
    expect(text(rowOf(running))).toContain('Playing 0:01:07')
    // The ended row does not tick.
    expect(rowOf(older).textContent).toContain('1 h 0 m')
  })

  it('offers Delete for an ended session and never for a running one', async () => {
    const running = runningSession({ id: 'r', started_at: NOW - 65_000 })
    const older = ended('a', 1)
    commands.sessionsList.mockResolvedValue(ok([running, older]))
    await open()
    expect(hasButton(deleteLabel(older))).toBe(true)
    expect(hasButton(deleteLabel(running))).toBe(false)
    expect(rowOf(running).querySelector('button')).toBeNull()
  })

  it('gives each Delete button a name that says which session it deletes', async () => {
    const a = ended('a', 1)
    const b = ended('b', 2)
    commands.sessionsList.mockResolvedValue(ok([a, b]))
    await open()
    const names = [...document.querySelectorAll('button.icon-btn')]
      .map((item) => item.getAttribute('aria-label'))
      .filter((name) => name?.startsWith('Delete session'))
    expect(names).toEqual([deleteLabel(a), deleteLabel(b)])
  })

  it('shows what the core refused, with a retry, when the first load fails', async () => {
    commands.sessionsList.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    expect(alerts()).toContain('The sessions could not be loaded. Database error Try again')
    commands.sessionsList.mockResolvedValue(ok([ended('a', 1)]))
    await button('Try again').trigger('click')
    await flushPromises()
    expect(rows()).toHaveLength(1)
    expect(alerts()).toEqual([])
  })

  it('keeps showing the list when a refresh fails', async () => {
    commands.sessionsList.mockResolvedValue(ok([ended('a', 1)]))
    await open()
    commands.sessionsList.mockResolvedValue(fail('internal.database', 'Database error'))
    emit('core-resync')
    await flushPromises()
    expect(rows()).toHaveLength(1)
  })

  it('escapes the text it shows: a source or an id from the core is never HTML', async () => {
    const odd = endedSession({ id: '<img src=x onerror=alert(1)>', source: '<b>x</b>' as never })
    commands.sessionsList.mockResolvedValue(ok([odd]))
    await open()
    expect(document.querySelector('img')).toBeNull()
    expect(document.querySelector('li b')).toBeNull()
    expect(text()).toContain('<b>x</b>')
  })

  it('shows timestamps that no date can show without breaking the page', async () => {
    const odd = endedSession({ id: 'odd', started_at: 9e15, ended_at: 9.1e15 })
    commands.sessionsList.mockResolvedValue(ok([odd, ended('a', 1)]))
    await open()
    expect(rows()).toHaveLength(2)
    expect(rowOf(odd).textContent).toContain('unknown time')
    expect(rowOf(odd).querySelector('time')?.hasAttribute('datetime')).toBe(false)
  })
})

describe('paging', () => {
  it('has no "Show older" when the page is not full', async () => {
    commands.sessionsList.mockResolvedValue(ok(page(1, SESSIONS_PAGE_SIZE - 1)))
    await open()
    expect(hasButton('Show older')).toBe(false)
  })

  it('shows "Show older" after a full page and loads the sessions before the last one', async () => {
    const first = page(1)
    commands.sessionsList.mockResolvedValueOnce(ok(first)).mockResolvedValueOnce(ok(page(201, 3)))
    await open()
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE)

    await button('Show older').trigger('click')
    await flushPromises()
    expect(commands.sessionsList).toHaveBeenLastCalledWith('g1', first.at(-1)!.started_at)
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 3)
    expect(rows().at(-1)?.dataset.sessionId).toBe('p203')
    // The short page was the last one.
    expect(hasButton('Show older')).toBe(false)
  })

  it('keeps the button when the older page is full again, and stops at an empty page', async () => {
    commands.sessionsList
      .mockResolvedValueOnce(ok(page(1)))
      .mockResolvedValueOnce(ok(page(201)))
      .mockResolvedValueOnce(ok([]))
    await open()
    await button('Show older').trigger('click')
    await flushPromises()
    expect(rows()).toHaveLength(2 * SESSIONS_PAGE_SIZE)
    expect(hasButton('Show older')).toBe(true)
    await button('Show older').trigger('click')
    await flushPromises()
    expect(hasButton('Show older')).toBe(false)
    expect(rows()).toHaveLength(2 * SESSIONS_PAGE_SIZE)
  })

  it('does not ask twice while a page loads', async () => {
    commands.sessionsList.mockResolvedValueOnce(ok(page(1)))
    await open()
    const pending = deferred()
    commands.sessionsList.mockReturnValueOnce(pending.promise)
    await button('Show older').trigger('click')
    expect(button('Show older').attributes('disabled')).toBeDefined()
    await button('Show older').trigger('click')
    expect(commands.sessionsList).toHaveBeenCalledTimes(2)
    pending.resolve(ok(page(201, 1)))
    await flushPromises()
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 1)
  })

  it('shows why an older page failed and keeps the list and the button', async () => {
    commands.sessionsList.mockResolvedValueOnce(ok(page(1)))
    await open()
    commands.sessionsList.mockResolvedValueOnce(fail('internal.database', 'Database error'))
    await button('Show older').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['Older sessions could not be loaded. Database error'])
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE)
    expect(hasButton('Show older')).toBe(true)

    commands.sessionsList.mockResolvedValueOnce(ok(page(201, 2)))
    await button('Show older').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual([])
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 2)
  })

  it('keeps the older pages when the list reloads', async () => {
    const first = page(1)
    const second = page(201, 5)
    commands.sessionsList.mockImplementation(async (_id, before) =>
      ok(before === null ? first : second),
    )
    await open()
    await button('Show older').trigger('click')
    await flushPromises()
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 5)

    commands.sessionsList.mockClear()
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    expect(commands.sessionsList.mock.calls).toEqual([
      ['g1', null],
      ['g1', first.at(-1)!.started_at],
    ])
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 5)
  })

  it('shows a session once when it moves between two pages during a reload', async () => {
    const first = page(1)
    const repeated = [first.at(-1)!, ended('new', 400)]
    commands.sessionsList.mockImplementation(async (_id, before) =>
      ok(before === null ? first : repeated),
    )
    await open()
    await button('Show older').trigger('click')
    await flushPromises()
    expect(rows()).toHaveLength(SESSIONS_PAGE_SIZE + 1)
  })
})

const ask = async (session: Session) => {
  await button(deleteLabel(session)).trigger('click')
  await flushPromises()
}
const confirmGroup = () => document.querySelector('[role="group"][aria-label^="Confirm deleting"]')

describe('deleting a session', () => {
  const a = ended('a', 1)
  const b = ended('b', 2, { source: 'manual' })
  beforeEach(() => commands.sessionsList.mockResolvedValue(ok([a, b])))

  it('asks first, in the page, and puts the focus on Cancel', async () => {
    await open()
    expect(confirmGroup()).toBeNull()
    await ask(b)
    expect(commands.sessionsDelete).not.toHaveBeenCalled()
    const group = confirmGroup()
    expect(group?.getAttribute('aria-label')).toBe(
      `Confirm deleting the session from ${format(b.started_at)}`,
    )
    expect(rowOf(b).contains(group)).toBe(true)
    expect(group?.textContent).toContain('You cannot undo this.')
    expect(focused()).toBe(button('Cancel', group!).element)
    // The button that opened it is off, and the other row is untouched.
    expect(button(deleteLabel(b)).attributes('disabled')).toBeDefined()
    expect(button(deleteLabel(a)).attributes('disabled')).toBeUndefined()
  })

  it('does nothing on Cancel and gives the focus back to the Delete button', async () => {
    await open()
    await ask(b)
    await button('Cancel').trigger('click')
    await flushPromises()
    expect(commands.sessionsDelete).not.toHaveBeenCalled()
    expect(confirmGroup()).toBeNull()
    expect(rows()).toHaveLength(2)
    expect(focused()).toBe(button(deleteLabel(b)).element)
  })

  it('cancels on Escape', async () => {
    await open()
    await ask(a)
    await button('Cancel').trigger('keydown', { key: 'Escape' })
    await flushPromises()
    expect(confirmGroup()).toBeNull()
    expect(commands.sessionsDelete).not.toHaveBeenCalled()
    expect(focused()).toBe(button(deleteLabel(a)).element)
  })

  it('has one confirmation open at a time', async () => {
    await open()
    await ask(a)
    await ask(b)
    expect(
      document.querySelectorAll('[role="group"][aria-label^="Confirm deleting"]'),
    ).toHaveLength(1)
    expect(rowOf(b).contains(confirmGroup())).toBe(true)
  })

  it('deletes after the confirmation, loads the list again and moves the focus to the heading', async () => {
    commands.sessionsDelete.mockResolvedValue(ok(null))
    await open()
    await ask(b)
    commands.sessionsList.mockResolvedValue(ok([a]))
    await button('Confirm delete').trigger('click')
    await flushPromises()

    expect(commands.sessionsDelete).toHaveBeenCalledTimes(1)
    expect(commands.sessionsDelete).toHaveBeenCalledWith('b')
    expect(rows().map((row) => row.dataset.sessionId)).toEqual(['a'])
    expect(confirmGroup()).toBeNull()
    expect(focused()).toBe(sectionHeading())
    expect(alerts()).toEqual([])
  })

  it('deletes a session of any source, the imported one too', async () => {
    const imported = ended('i', 5, { source: 'imported' })
    commands.sessionsList.mockResolvedValue(ok([a, imported]))
    commands.sessionsDelete.mockResolvedValue(ok(null))
    await open()
    await ask(imported)
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(commands.sessionsDelete).toHaveBeenCalledWith('i')
  })

  it('sends one delete when Confirm is pressed twice', async () => {
    const pending = deferred()
    commands.sessionsDelete.mockReturnValue(pending.promise)
    await open()
    await ask(a)
    await button('Confirm delete').trigger('click')
    await button('Confirm delete').trigger('click')
    expect(commands.sessionsDelete).toHaveBeenCalledTimes(1)
    pending.resolve(ok(null))
    await flushPromises()
  })

  it('says that the session is running when the core refuses with session.running, and loads again', async () => {
    commands.sessionsDelete.mockResolvedValue(
      fail('session.running', 'The session is still running'),
    )
    await open()
    await ask(a)
    commands.sessionsList.mockClear()
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This session is still running. You can delete it after it ends.'])
    expect(confirmGroup()).toBeNull()
    expect(commands.sessionsList).toHaveBeenCalled()
  })

  it('says that the session is gone when the core answers session.not_found, and loads again', async () => {
    commands.sessionsDelete.mockResolvedValue(fail('session.not_found', 'Session not found'))
    await open()
    await ask(a)
    commands.sessionsList.mockResolvedValue(ok([b]))
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['This session no longer exists. It may have been deleted already.'])
    expect(rows().map((row) => row.dataset.sessionId)).toEqual(['b'])
    expect(focused()).toBe(sectionHeading())
  })

  it('shows another failure, keeps the row and the focus on its Delete button', async () => {
    commands.sessionsDelete.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    await ask(a)
    commands.sessionsList.mockClear()
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toEqual(['The session could not be deleted. Database error'])
    expect(rows()).toHaveLength(2)
    expect(commands.sessionsList).not.toHaveBeenCalled()
    expect(focused()).toBe(button(deleteLabel(a)).element)
  })

  it('clears an old error when the user asks again', async () => {
    commands.sessionsDelete.mockResolvedValue(fail('internal.database', 'Database error'))
    await open()
    await ask(a)
    await button('Confirm delete').trigger('click')
    await flushPromises()
    expect(alerts()).toHaveLength(1)
    await ask(a)
    expect(alerts()).toEqual([])
  })
})

const reloaded = async (fire: () => void) => {
  await open()
  commands.sessionsList.mockClear()
  fire()
  await flushPromises()
  return commands.sessionsList.mock.calls.length
}

describe('the list follows the core', () => {
  it('loads again on games-changed for this game', async () => {
    expect(await reloaded(() => emit('games-changed', { game_ids: ['g1'] }))).toBe(1)
  })

  it('loads again on games-changed for several games, or for all (an empty list)', async () => {
    expect(await reloaded(() => emit('games-changed', { game_ids: ['x', 'g1'] }))).toBe(1)
    resetStores()
    app.wrapper.unmount()
    expect(await reloaded(() => emit('games-changed', { game_ids: [] }))).toBe(1)
  })

  it('does not load again on games-changed for another game', async () => {
    expect(await reloaded(() => emit('games-changed', { game_ids: ['other'] }))).toBe(0)
  })

  it('loads again when a session of this game starts', async () => {
    expect(
      await reloaded(() =>
        emit('session-started', { session_id: 's9', game_id: 'g1', started_at: NOW }),
      ),
    ).toBe(1)
  })

  it('loads again when a session of this game ends, and shows its end', async () => {
    const running = runningSession({ id: 'r', started_at: NOW - 120_000 })
    commands.sessionsList.mockResolvedValue(ok([running]))
    await open()
    expect(rowOf(running).textContent).toContain('Still running')
    const done = { ...running, ended_at: NOW - 60_000 }
    commands.sessionsList.mockResolvedValue(ok([done]))
    emit('session-ended', {
      session_id: 'r',
      game_id: 'g1',
      started_at: running.started_at,
      ended_at: done.ended_at,
    })
    await flushPromises()
    expect(rowOf(done).textContent).not.toContain('Still running')
    expect(rowOf(done).textContent).toContain('1 m')
    expect(hasButton(deleteLabel(done))).toBe(true)
  })

  it('ignores session events of other games', async () => {
    expect(
      await reloaded(() => {
        emit('session-started', { session_id: 's9', game_id: 'other', started_at: NOW })
        emit('session-ended', { session_id: 's9', game_id: 'other', started_at: 0, ended_at: 1 })
      }),
    ).toBe(0)
  })

  it('loads again on core-resync', async () => {
    expect(await reloaded(() => emit('core-resync'))).toBe(1)
  })

  it('stops listening when the page closes', async () => {
    await open()
    const names = ['games-changed', 'session-started', 'session-ended', 'core-resync'] as const
    const before = Object.fromEntries(names.map((name) => [name, listenerCount(name)]))
    await link('Library').trigger('click')
    await flushPromises()
    const left = (name: (typeof names)[number]) => before[name]! - listenerCount(name)
    // The session list and the game detail both listen to these. Only the list listens to session-started.
    expect(left('session-started')).toBe(1)
    expect(left('games-changed')).toBeGreaterThanOrEqual(2)
    expect(left('session-ended')).toBeGreaterThanOrEqual(2)
    expect(left('core-resync')).toBeGreaterThanOrEqual(2)
    commands.sessionsList.mockClear()
    emit('games-changed', { game_ids: ['g1'] })
    emit('session-started', { session_id: 'x', game_id: 'g1', started_at: 0 })
    emit('session-ended', { session_id: 'x', game_id: 'g1', started_at: 0, ended_at: 1 })
    emit('core-resync')
    await flushPromises()
    expect(commands.sessionsList).not.toHaveBeenCalled()
  })

  it('uses the answer of the latest load when two loads overlap', async () => {
    await open()
    const old = deferred()
    commands.sessionsList.mockReturnValueOnce(old.promise)
    emit('games-changed', { game_ids: ['g1'] })
    commands.sessionsList.mockResolvedValueOnce(ok([ended('new', 1)]))
    emit('games-changed', { game_ids: ['g1'] })
    await flushPromises()
    old.resolve(ok([ended('old', 1)]))
    await flushPromises()
    expect(rows().map((row) => row.dataset.sessionId)).toEqual(['new'])
  })
})
