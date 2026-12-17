import { describe, expect, it } from 'vitest'
import { formatBytes, formatClock, formatDuration, formatRelative } from './format'

describe('formatDuration', () => {
  it.each([
    [0, '0 m'],
    [1, '< 1 m'],
    [59, '< 1 m'],
    [60, '1 m'],
    [59 * 60 + 59, '59 m'],
    [3600, '1 h 0 m'],
    [12 * 3600 + 5 * 60 + 30, '12 h 5 m'],
    [1000 * 3600, '1000 h 0 m'],
  ])('%i seconds is %s', (seconds, text) => {
    expect(formatDuration(seconds)).toBe(text)
  })

  it('treats a negative or broken number as zero', () => {
    expect(formatDuration(-5)).toBe('0 m')
    expect(formatDuration(Number.NaN)).toBe('0 m')
  })
})

describe('formatClock', () => {
  it.each([
    [0, '0:00:00'],
    [7, '0:00:07'],
    [65, '0:01:05'],
    [3600, '1:00:00'],
    [3600 * 12 + 34 * 60 + 56, '12:34:56'],
    [100 * 3600, '100:00:00'],
  ])('%i seconds is %s', (seconds, text) => {
    expect(formatClock(seconds)).toBe(text)
  })

  it('drops fractions and clamps below zero', () => {
    expect(formatClock(7.9)).toBe('0:00:07')
    expect(formatClock(-1)).toBe('0:00:00')
  })
})

describe('formatRelative', () => {
  const now = Date.UTC(2026, 11, 15, 12, 0, 0)
  const ago = (seconds: number) => formatRelative(now - seconds * 1000, now, 'en')

  it('says Never when there is no date', () => {
    expect(formatRelative(null, now, 'en')).toBe('Never')
    expect(formatRelative(undefined, now, 'en')).toBe('Never')
  })

  it.each([
    [5, 'now'],
    [90, '1 minute ago'],
    [3 * 3600, '3 hours ago'],
    [24 * 3600, 'yesterday'],
    [3 * 24 * 3600, '3 days ago'],
    [14 * 24 * 3600, '2 weeks ago'],
    [60 * 24 * 3600, '2 months ago'],
    [400 * 24 * 3600, 'last year'],
  ])('%i seconds ago reads %s', (seconds, text) => {
    expect(ago(seconds)).toBe(text)
  })

  it('counts a moment in the future as now', () => {
    expect(formatRelative(now + 60_000, now, 'en')).toBe('now')
  })
})

describe('formatBytes', () => {
  it.each([
    [0, '0 bytes'],
    [1, '1 byte'],
    [1023, '1023 bytes'],
    [1024, '1.0 KB'],
    [1536, '1.5 KB'],
    [1024 * 1024, '1.0 MB'],
    [3.5 * 1024 * 1024, '3.5 MB'],
    [1024 ** 3, '1.0 GB'],
    [1024 ** 4, '1.0 TB'],
    [5 * 1024 ** 5, '5120.0 TB'],
  ])('%i bytes is %s', (bytes, text) => {
    expect(formatBytes(bytes)).toBe(text)
  })

  it('treats a negative or broken number as zero', () => {
    expect(formatBytes(-5)).toBe('0 bytes')
    expect(formatBytes(Number.NaN)).toBe('0 bytes')
  })
})
