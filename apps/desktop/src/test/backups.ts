// Helpers for the tests of the save backup UI: the section of the game page, and the events that it listens to.
import { flushPromises } from '@vue/test-utils'
import { alerts, button, text } from './dom'
import { mountApp } from './app'
import { commands, ok } from './core'
import { backupConfig, detail } from './fixtures'
import type { BackupConfig, Snapshot } from '../models'

/** The Save backups section of the game page, so a test does not read another section by mistake. */
export function section(): HTMLElement {
  const found = document.querySelector<HTMLElement>('[aria-labelledby="backups-title"]')
  if (!found) throw new Error('no Save backups section')
  return found
}
export const sectionText = (): string => text(section())
export const sectionButton = (name: string | RegExp) => button(name, section())
export const sectionAlerts = (): string[] => alerts(section())
export const hasSectionButton = (name: string | RegExp): boolean => {
  try {
    sectionButton(name)
    return true
  } catch {
    return false
  }
}
export const isDisabled = (wrapper: { attributes(name: string): string | undefined }): boolean =>
  wrapper.attributes('disabled') !== undefined

/** The status messages (`role="status"`) of a part of the page, as text, without the empty ones. */
export const statuses = (root: ParentNode = document.body): string[] =>
  [...root.querySelectorAll('[role="status"]')]
    .map((s) => (s.textContent ?? '').replace(/\s+/g, ' ').trim())
    .filter((s) => s !== '')

/** A snapshot row of the list. */
export const rowOf = (id: string): HTMLElement =>
  document.querySelector<HTMLElement>(`li[data-snapshot-id="${id}"]`)!
export const rows = (): HTMLElement[] => [
  ...document.querySelectorAll<HTMLElement>('li[data-snapshot-id]'),
]

/** What a `backup-progress` event carries. The defaults are a snapshot of this game, 3 of 10 files. */
export const progressEvent = (overrides: Record<string, unknown> = {}) => ({
  game_id: 'g1',
  operation: 'snapshot',
  done_files: 3,
  total_files: 10,
  done_bytes: 1024,
  total_bytes: 10 * 1024,
  finished: false,
  ...overrides,
})

/** Opens the game page with a save backup config and snapshots. */
export async function openGame(
  config: BackupConfig | null = backupConfig(),
  snapshots: Snapshot[] = [],
): Promise<Awaited<ReturnType<typeof mountApp>>> {
  commands.gamesGet.mockResolvedValue(ok(detail()))
  commands.backupsConfigGet.mockResolvedValue(ok(config))
  commands.backupsSnapshotsList.mockResolvedValue(ok(snapshots))
  const app = await mountApp('/games/g1')
  await flushPromises()
  return app
}
