// Runs the tests of a `describe` in a given time zone. Node reads `process.env.TZ` again when it changes, so `Date`
// and `Intl` follow it, and a test can check what the page does on a day when the clocks change. The check in
// `beforeEach` fails loudly if a platform does not honour the variable, so a test never passes in the wrong zone.
import { afterEach, beforeEach, expect } from 'vitest'

export function useTimeZone(zone: string): void {
  let before: string | undefined
  beforeEach(() => {
    before = process.env.TZ
    process.env.TZ = zone
    expect(Intl.DateTimeFormat().resolvedOptions().timeZone).toBe(zone)
  })
  afterEach(() => {
    if (before === undefined) delete process.env.TZ
    else process.env.TZ = before
  })
}
