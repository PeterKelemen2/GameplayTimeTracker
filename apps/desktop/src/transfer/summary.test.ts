// The summaries show what an import reports. They hold words that come from files, so the tests here feed them
// hostile text and check that it stays text. The flows are tested with the pages that use the summaries.
import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import { importedGame, importSummary, legacySummary } from './fixtures'
import ImportSummary from './ImportSummary.vue'
import LegacySummary from './LegacySummary.vue'
import { count, countOf } from './words'

const HOSTILE = [
  '<img src=x onerror=alert(1)>',
  '<script>alert(1)</script>',
  '"><svg onload=alert(1)>',
  '&lt;b&gt;',
  'javascript:alert(1)',
  '‮evil‬',
  'line\nbreak',
]

const clean = (text: string): string => text.replace(/\s+/g, ' ').trim()

describe('count', () => {
  it('uses the singular for exactly one', () => {
    expect(count(1, 'game')).toBe('1 game')
    expect(count(0, 'game')).toBe('0 games')
    expect(count(2, 'game')).toBe('2 games')
    expect(count(1, 'more entry', 'more entries')).toBe('1 more entry')
    expect(count(3, 'more entry', 'more entries')).toBe('3 more entries')
    expect(countOf(1, 'launch_config')).toBe('1 launch config')
    expect(countOf(2, 'matcher')).toBe('2 process matchers')
  })
})

describe.each(HOSTILE)('text from a file: %j', (hostile) => {
  it('stays text in the summary of a v2 import', () => {
    const wrapper = mount(LegacySummary, {
      props: {
        level: 3,
        shortcut: 'none',
        summary: legacySummary({
          games: [importedGame({ name: hostile })],
          skipped: [{ index: 0, name: hostile, reason: 'already_imported' }],
          settings_skipped: [{ key: hostile, reason: 'invalid_value' }],
          themes_imported: [hostile],
          themes_skipped: [{ index: 1, name: hostile, reason: 'name_taken' }],
          backup_configs_dropped: [{ index: 2, name: hostile, reason: 'gtt_data' }],
        }),
      },
    })
    expect(wrapper.find('img').exists()).toBe(false)
    expect(wrapper.find('script').exists()).toBe(false)
    expect(wrapper.find('svg').exists()).toBe(false)
    expect(wrapper.find('a').exists()).toBe(false)
    expect(clean(wrapper.text())).toContain(clean(hostile))
    expect(wrapper.html()).not.toContain('<img')
    expect(wrapper.html()).not.toContain('<script')
  })

  it('stays text in the summary of an export file', () => {
    const wrapper = mount(ImportSummary, {
      props: {
        level: 3,
        summary: importSummary({
          settings_changed: [hostile],
          settings_skipped: [hostile],
          settings_skipped_total: 1,
          theme_repairs: [{ theme_id: 't', path: hostile, code: 'missing' }],
          theme_repairs_total: 1,
        }),
      },
    })
    expect(wrapper.find('img').exists()).toBe(false)
    expect(wrapper.find('script').exists()).toBe(false)
    expect(wrapper.find('svg').exists()).toBe(false)
    expect(wrapper.find('a').exists()).toBe(false)
    expect(clean(wrapper.text())).toContain(clean(hostile))
  })
})

/** The text of a replace summary that kept `n` games, `cleared` of which lost a link. */
function keptText(n: number, cleared: number): string {
  return clean(
    mount(ImportSummary, {
      props: {
        level: 3,
        summary: importSummary({
          mode: 'replace',
          deleted: {
            games: 1,
            launch_configs: 0,
            matchers: 0,
            sessions: 0,
            themes: 0,
            games_kept_for_backups: n,
          },
          kept_for_backups: Array.from({ length: cleared }, (_, i) => ({
            game_id: `g${i}`,
            legacy_key_cleared: true,
            sgdb_id_cleared: false,
          })),
        }),
      },
    }).text(),
  )
}

describe('the summary of an export file', () => {
  it('has no inline style and no link', () => {
    const wrapper = mount(ImportSummary, { props: { level: 3, summary: importSummary() } })
    expect(wrapper.find('[style]').exists()).toBe(false)
    expect(wrapper.find('a').exists()).toBe(false)
  })

  it('has a table with a caption, column headers and row headers', () => {
    const wrapper = mount(ImportSummary, { props: { level: 3, summary: importSummary() } })
    expect(wrapper.find('table caption').text()).toContain('What the import did')
    expect(wrapper.findAll('thead th[scope="col"]')).toHaveLength(5)
    expect(wrapper.findAll('tbody th[scope="row"]')).toHaveLength(6)
  })

  it('lists the save backup settings that were left out, by reason', () => {
    const gameId = '00000000-0000-0000-0000-000000000001'
    const wrapper = mount(ImportSummary, {
      props: {
        level: 3,
        summary: importSummary({
          backup_configs: { new: 2, changed: 1, unchanged: 0, skipped: 1 },
          backup_configs_dropped: [
            { game_id: gameId, reason: 'home' },
            { game_id: gameId, reason: 'home' },
            { game_id: gameId, reason: 'invalid_path' },
          ],
          backup_configs_dropped_total: 5,
        }),
      },
    })
    const text = clean(wrapper.text())
    expect(text).toContain('Save backup settings left out')
    expect(text).toContain(
      '2 save backup settings left out, because its save folder is your home folder, or a folder that holds it.',
    )
    expect(text).toContain('1 save backup setting left out, because its save folder is not a plain')
    expect(text).toContain('2 more settings left out, not listed here.')
    expect(text).not.toContain(gameId)
  })

  it('says how many games a replace kept for their backups', () => {
    expect(keptText(0, 0)).not.toContain('kept, hidden')
    expect(keptText(1, 0)).toContain('1 game was kept, hidden, because it has save snapshots.')
    expect(keptText(1, 0)).not.toContain('lost')
    expect(keptText(3, 2)).toContain('3 games were kept, hidden, because they have save snapshots.')
    expect(keptText(3, 2)).toContain('2 of them lost their link')
  })

  it('titles the summary at the level that the page needs', () => {
    for (const level of [2, 3, 4] as const) {
      const wrapper = mount(ImportSummary, { props: { level, summary: importSummary() } })
      expect(wrapper.find(`h${level}`).text()).toBe('Import finished')
      expect(wrapper.findAll('h2, h3, h4')).toHaveLength(1)
    }
  })

  it('is a region named by its title', () => {
    const wrapper = mount(ImportSummary, { props: { level: 3, summary: importSummary() } })
    const region = wrapper.get('section')
    expect(wrapper.get(`#${region.attributes('aria-labelledby')}`).text()).toBe('Import finished')
  })

  it('groups skipped entries, and words an unknown reason without breaking', () => {
    const wrapper = mount(ImportSummary, {
      props: {
        level: 3,
        summary: importSummary({
          skipped: [
            { kind: 'session', id: 'a', reason: 'overlap' },
            // A newer core may send a reason that this build does not know.
            { kind: 'session', id: 'b', reason: 'brand_new_reason' as never },
          ],
          skipped_total: 2,
        }),
      },
    })
    const text = clean(wrapper.text())
    expect(text).toContain('1 session skipped: an overlap with a session of the same game.')
    expect(text).toContain('1 session skipped: a reason that this version of GTT has no words for.')
  })

  it('shows no skipped part when nothing was skipped', () => {
    const wrapper = mount(ImportSummary, { props: { level: 3, summary: importSummary() } })
    expect(wrapper.text()).not.toContain('Skipped:')
    expect(clean(wrapper.text())).not.toContain('Skipped entries')
  })

  it('never shows a negative count of entries that are not listed', () => {
    const wrapper = mount(ImportSummary, {
      props: {
        level: 3,
        summary: importSummary({
          skipped: [{ kind: 'game', id: 'a', reason: 'already_present' }],
          skipped_total: 0,
          settings_skipped: ['a', 'b'],
          settings_skipped_total: 1,
          theme_repairs: [{ theme_id: 't', path: 'a', code: 'invalid' }],
          theme_repairs_total: 0,
        }),
      },
    })
    expect(wrapper.text()).not.toMatch(/-\d/)
    expect(wrapper.text()).not.toContain('more entr')
    expect(wrapper.text()).not.toContain('more, not listed')
  })
})

describe('the summary of a v2 import', () => {
  it('has no inline style and no link', () => {
    const wrapper = mount(LegacySummary, {
      props: { level: 3, shortcut: 'kept', summary: legacySummary() },
    })
    expect(wrapper.find('[style]').exists()).toBe(false)
    expect(wrapper.find('a').exists()).toBe(false)
  })

  it('reaches the list of games with the keyboard: a details element with a summary', () => {
    const wrapper = mount(LegacySummary, {
      props: { level: 3, shortcut: 'none', summary: legacySummary() },
    })
    expect(wrapper.find('details > summary').text()).toBe('Show the 1 imported game')
  })

  it('words an unknown reason without breaking', () => {
    const wrapper = mount(LegacySummary, {
      props: {
        level: 3,
        shortcut: 'none',
        summary: legacySummary({
          skipped: [{ index: 0, name: 'A', reason: 'brand_new' as never }],
          games: [importedGame({ session: false, no_session: 'brand_new' as never })],
        }),
      },
    })
    const text = clean(wrapper.text())
    expect(text).toContain('A was skipped because of a reason that GTT has no words for.')
    expect(text).toContain('all of its playtime is imported time')
  })

  it('shows a game with no reason for a missing session in plain words', () => {
    const wrapper = mount(LegacySummary, {
      props: {
        level: 3,
        shortcut: 'none',
        summary: legacySummary({ games: [importedGame({ session: false, no_session: null })] }),
      },
    })
    expect(clean(wrapper.text())).toContain('(all of its playtime is imported time)')
  })

  it('does not break on a huge library', () => {
    const games = Array.from({ length: 2000 }, (_, i) =>
      importedGame({ id: `g${i}`, name: `Game ${i}`, total_seconds: i * 60 }),
    )
    const wrapper = mount(LegacySummary, {
      props: { level: 3, shortcut: 'none', summary: legacySummary({ games }) },
    })
    expect(wrapper.findAll('details li')).toHaveLength(2000)
    expect(clean(wrapper.text())).toContain('Imported 2000 games')
  })

  it('adds the playtime of the games without rounding each one up', () => {
    const wrapper = mount(LegacySummary, {
      props: {
        level: 3,
        shortcut: 'none',
        summary: legacySummary({
          games: [
            importedGame({ id: 'a', total_seconds: 40 }),
            importedGame({ id: 'b', total_seconds: 40 }),
          ],
        }),
      },
    })
    // 80 s in all is 1 minute, not the two "< 1 m" of the games.
    expect(clean(wrapper.text())).toContain('Imported 2 games, with 1 m of playtime in all.')
  })
})
