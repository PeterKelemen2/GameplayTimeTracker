import { describe, expect, it } from 'vitest'
import { IpcError } from '../ipc'
import { describeExportError, describeImportError, describeLegacyError } from './errors'

const error = (code: string, message = 'core text', details?: unknown) =>
  new IpcError({ code, message, details: details as never })

describe('describeImportError', () => {
  it('names both versions of an export that is too new', () => {
    const { message } = describeImportError(
      error('transfer.unsupported_version', 'x', { found: 7, supported: 1 }),
      'merge',
    )
    expect(message).toContain('export format version 7')
    expect(message).toContain('reads up to version 1')
    expect(message).toContain('Update GTT')
  })

  it.each([
    ['no details', undefined],
    ['null details', null],
    ['an array', [7, 1]],
    ['a string', 'found 7'],
    ['numbers as text', { found: '7', supported: '1' }],
    ['one number', { found: 7 }],
    ['a negative number', { found: -1, supported: 1 }],
    ['a fraction', { found: 1.5, supported: 1 }],
    ['a number too large to be exact', { found: 1e30, supported: 1 }],
    ['markup', { found: '<b>7</b>', supported: '<b>1</b>' }],
  ])('gives a general text, and no number, for a version error with %s', (_, details) => {
    const { message } = describeImportError(
      error('transfer.unsupported_version', 'x', details),
      'merge',
    )
    expect(message).toBe(
      'This file was made by a newer version of GTT. Update GTT, then import the file again.',
    )
  })

  it('never shows the core message of a code that it has words for, except a place in the file', () => {
    for (const code of [
      'transfer.too_large',
      'transfer.session_running',
      'transfer.backup_failed',
    ]) {
      expect(describeImportError(error(code, 'SECRET core text'), 'replace').message).not.toContain(
        'SECRET',
      )
    }
    expect(
      describeImportError(error('transfer.invalid_file', 'games[0].name is empty'), 'merge')
        .message,
    ).toContain('games[0].name is empty')
  })

  it('gives no web address for an import of an export file', () => {
    expect(describeImportError(error('transfer.too_large'), 'merge').releaseUrl).toBeNull()
  })

  it('tells merge and replace apart for a running game', () => {
    expect(describeImportError(error('transfer.session_running'), 'merge').message).toBe(
      'A game is running. Close it, then try again.',
    )
    expect(describeImportError(error('transfer.session_running'), 'replace').message).toContain(
      'Replacing your data would delete it under the tracker.',
    )
  })

  it('shows the core message after a lead-in for a code that it has no words for', () => {
    expect(
      describeImportError(error('internal.io', 'A file could not be read'), 'merge').message,
    ).toBe('The file could not be imported. A file could not be read')
  })
})

describe('describeExportError', () => {
  it('says that no file was written', () => {
    expect(describeExportError(error('internal.io', 'A file could not be written'))).toBe(
      'The export failed, and no file was written. A file could not be written',
    )
  })
})

describe('describeLegacyError', () => {
  const URL = 'https://github.com/example/example/releases/tag/v2.0.0'

  it('gives the release address of an unsupported version', () => {
    const failure = describeLegacyError(
      error('legacy.unsupported_version', 'x', { release_url: URL }),
      'folder',
    )
    expect(failure.releaseUrl).toBe(URL)
    expect(failure.link).toBe('release_v2')
    expect(failure.message).toContain('Download v2.0.0 from the releases page')
  })

  it.each([
    ['http', 'http://example.test/v2.0.0'],
    ['javascript', 'javascript:alert(1)'],
    ['data', 'data:text/html,<script>alert(1)</script>'],
    ['file', 'file:///etc/passwd'],
    ['a space', 'https://example.test/a b'],
    ['a line break', 'https://example.test/a\nb'],
    ['a trailing line break', 'https://example.test/\n'],
    ['a bidi control character', 'https://example.test/‮fdp.exe'],
    ['non-ASCII text', 'https://exämple.test/'],
    ['no host', 'https://'],
    ['text before the scheme', ' https://example.test/'],
    ['a very long address', `https://example.test/${'a'.repeat(400)}`],
    ['a number', 42],
    ['null', null],
    ['an object', { url: URL }],
    ['an array', [URL]],
  ])('shows no address when the details hold %s', (_, value) => {
    const failure = describeLegacyError(
      error('legacy.unsupported_version', 'x', { release_url: value }),
      'folder',
    )
    expect(failure.releaseUrl).toBeNull()
    // The button needs no address from the details: Rust holds it.
    expect(failure.link).toBe('release_v2')
    expect(failure.message).toContain('Download v2.0.0 from the releases page')
  })

  it('shows no address when the details are missing or are not an object', () => {
    for (const details of [undefined, null, 'x', 7, [URL]]) {
      expect(
        describeLegacyError(error('legacy.unsupported_version', 'x', details), 'folder').releaseUrl,
      ).toBeNull()
    }
  })

  it('gives an address or a link for no other code, even when the details have one', () => {
    for (const code of ['legacy.damaged', 'legacy.not_found', 'internal.io']) {
      const failure = describeLegacyError(error(code, 'x', { release_url: URL }), 'folder')
      expect(failure.releaseUrl).toBeNull()
      expect(failure.link).toBeNull()
    }
  })

  it('tells a folder that was picked from a place that GTT found', () => {
    expect(describeLegacyError(error('legacy.not_found'), 'folder').message).toContain(
      'That folder has no data.json',
    )
    expect(describeLegacyError(error('legacy.not_found'), 'detected').message).toContain(
      'cannot find the data.json of Gameplay Time Tracker 2 any more',
    )
  })

  it('never shows the core message of a code that it has words for', () => {
    for (const code of [
      'legacy.not_found',
      'legacy.file_rejected',
      'legacy.too_large',
      'legacy.damaged',
      'legacy.unsupported_version',
      'transfer.backup_failed',
    ]) {
      expect(describeLegacyError(error(code, 'SECRET core text'), 'folder').message).not.toContain(
        'SECRET',
      )
    }
  })
})
