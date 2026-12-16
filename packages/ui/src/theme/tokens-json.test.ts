// @vitest-environment node
// Keeps `tokens.json` current. The core embeds that file to validate theme documents (ADR 0021), so the token list
// in tokens.ts stays the single source for both sides.
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { expect, it } from 'vitest'
import { MAX_THEME_BYTES, THEME_VERSION, TOKENS, type TokenSpec } from './tokens.ts'

const FILE = fileURLToPath(new URL('./tokens.json', import.meta.url))
const REFRESH = 'UPDATE_TOKENS_JSON=1 pnpm --filter @gtt/ui test'

/** What the core needs from each token: where it is, its kind and, for numbers, its range. */
function expected() {
  return {
    '//': `Generated from tokens.ts by tokens-json.test.ts for the core's theme validator (ADR 0021). Do not edit; run: ${REFRESH}`,
    version: THEME_VERSION,
    maxThemeBytes: MAX_THEME_BYTES,
    tokens: (TOKENS as readonly TokenSpec[]).map((token) =>
      token.kind === 'px' || token.kind === 'number'
        ? { path: token.path, kind: token.kind, min: token.min, max: token.max }
        : { path: token.path, kind: token.kind },
    ),
  }
}

it('tokens.json matches the token list', () => {
  const fresh = expected()
  if (process.env['UPDATE_TOKENS_JSON'] !== undefined) {
    writeFileSync(FILE, `${JSON.stringify(fresh, null, 2)}\n`)
    return
  }
  let committed: unknown = null
  try {
    committed = JSON.parse(readFileSync(FILE, 'utf8'))
  } catch {
    // Missing or not JSON: the comparison below fails with the command to run.
  }
  expect(
    committed,
    `packages/ui/src/theme/tokens.json is stale. Run \`${REFRESH}\` and commit it.`,
  ).toEqual(fresh)
})
