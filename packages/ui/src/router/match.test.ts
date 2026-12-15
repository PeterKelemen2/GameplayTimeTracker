import { describe, expect, it } from 'vitest'
import { build, compile, match } from './match.ts'

const table = compile({
  library: { path: '/' },
  game: { path: '/games/:id' },
  gameTab: { path: '/games/:id/:tab' },
  newGame: { path: '/games/new' }, // Declared after `game` on purpose: static still wins.
  first: { path: '/:a/x' },
  second: { path: '/x/:b' },
  twinA: { path: '/twin/:a' },
  twinB: { path: '/twin/:b' },
})
const route = (name: string) => table.find((r) => r.name === name)!

describe('match', () => {
  it('matches static and param segments', () => {
    expect(match(table, '/')).toEqual({ name: 'library', params: {} })
    expect(match(table, '/games/42')).toEqual({ name: 'game', params: { id: '42' } })
    expect(match(table, '/games/42/stats')).toEqual({
      name: 'gameTab',
      params: { id: '42', tab: 'stats' },
    })
  })

  it('ignores one trailing slash', () => {
    expect(match(table, '/games/42/')).toEqual({ name: 'game', params: { id: '42' } })
  })

  it('never matches a param against an empty segment', () => {
    expect(match(table, '/games/')).toBeNull()
    expect(match(table, '/games//stats')).toBeNull()
  })

  it('never lets a param span a raw slash', () => {
    expect(match(table, '/games/a/b/c')).toBeNull()
  })

  it('decodes params', () => {
    expect(match(table, '/games/a%20b')?.params).toEqual({ id: 'a b' })
    expect(match(table, '/games/a%2Fb')?.params).toEqual({ id: 'a/b' })
    expect(match(table, '/games/%C3%A9%F0%9F%8E%AE')?.params).toEqual({ id: 'é🎮' })
    expect(match(table, '/games/100%25')?.params).toEqual({ id: '100%' })
  })

  it('treats malformed escapes as no match instead of throwing', () => {
    expect(() => match(table, '/games/%E0%A4%A')).not.toThrow()
    expect(match(table, '/games/%E0%A4%A')).toBeNull()
    expect(match(table, '/games/%')).toBeNull()
  })

  it('rejects paths that do not start with a slash', () => {
    expect(match(table, '')).toBeNull()
    expect(match(table, 'games/1')).toBeNull()
  })

  it('prefers a static segment over a param, whatever the declaration order', () => {
    expect(match(table, '/games/new')?.name).toBe('newGame')
    expect(match(table, '/x/x')?.name).toBe('second') // The first differing segment decides.
  })

  it('keeps declaration order for routes of the same shape', () => {
    expect(match(table, '/twin/1')).toEqual({ name: 'twinA', params: { a: '1' } })
  })

  it('rejects route paths without a leading slash', () => {
    expect(() => compile({ bad: { path: 'games' } })).toThrow(/must start with/)
  })
})

describe('build', () => {
  it('encodes params and round-trips through match', () => {
    for (const id of ['a b', 'a/b', 'é🎮', '100%', '?#&', '...', '.x']) {
      const { path, params } = build(route('game'), { id })
      expect(path.split('/')).toHaveLength(3)
      expect(match(table, path)).toEqual({ name: 'game', params })
      expect(params).toEqual({ id })
    }
  })

  it('keeps only the route params and freezes them', () => {
    const { params } = build(route('game'), { id: '1', extra: 'x' })
    expect(params).toEqual({ id: '1' })
    expect(Object.isFrozen(params)).toBe(true)
  })

  it('rejects missing, empty and dot-segment params, which URLs cannot carry', () => {
    for (const id of [undefined, '', '.', '..']) {
      expect(() => build(route('game'), { id } as Record<string, string>)).toThrow(/param "id"/)
    }
  })

  it('builds the root path', () => {
    expect(build(route('library')).path).toBe('/')
  })
})
