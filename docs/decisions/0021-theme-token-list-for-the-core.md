# 0021: The core reads the theme token list from a JSON file that a test generates from `tokens.ts`

**Status:** Accepted (2026-12-16)

## Context

The token list in `packages/ui/src/theme/tokens.ts` is the single source of truth for the theme document
([frontend.md § Theming](../architecture/frontend.md#theming)). The UI's theme engine and the theme editor read it.

The core must validate every theme document before it stores one
([desktop.md § Themes](../architecture/desktop.md#themes)). This check is a CSS-injection boundary, so the core must
know every token: its path, its kind, and for numbers its range. The core is Rust and cannot import a TypeScript
module. The docs did not say how the core gets the list.

The options were:

- **Copy the list into Rust by hand.** Two lists drift apart, and nothing finds the drift.
- **Generate Rust code from `tokens.ts` in `build.rs`.** The Rust build would then need Node and the pnpm workspace.
  CI builds Rust without them.
- **Move the list to a JSON file, and make `tokens.ts` import it.** The list would lose its TypeScript literal types,
  which give the `Theme` type, `TokenPath` and the editor their exact keys.
- **Generate a JSON file from `tokens.ts` with a test, commit it, and embed it in Rust.**

## Decision

- `packages/ui/src/theme/tokens.json` holds what the core needs from each token: `path`, `kind`, and `min` and
  `max` for numbers. It also holds `version` (`THEME_VERSION`) and `maxThemeBytes` (`MAX_THEME_BYTES`).
- A vitest test (`tokens-json.test.ts`) builds the same data from `TOKENS` and compares it with the committed file.
  If they differ, the test fails and names the command that writes the file again:
  `UPDATE_TOKENS_JSON=1 pnpm --filter @gtt/ui test`. This is the same pattern as `bindings.ts`
  (`UPDATE_BINDINGS=1 cargo test -p gtt-desktop bindings`).
- The test compares parsed JSON, not text, so the formatter can change the file's layout.
- `desktop-core` embeds the file with `include_str!` (`crates/desktop-core/src/themes/tokens.rs`), as it embeds the
  built-in themes ([ADR 0017](0017-built-in-dark-and-light-themes.md)). It parses the file once and refuses a file
  whose version or size limit differs from its own constants.
- Rust tests check that the file parses, and that both built-in themes validate against it with no issues.

```mermaid
flowchart LR
    tokens["tokens.ts (TOKENS)"] -->|"vitest writes or compares"| json["tokens.json"]
    json -->|"include_str!"| core["desktop-core validator"]
    builtin["builtin/dark.json, light.json"] -->|"import"| ui["UI theme engine"]
    builtin -->|"include_str!"| core
    tokens --> ui
```

## Consequences

- `tokens.ts` stays the one place to edit. A change there that skips the refresh fails the UI tests, so CI catches
  it.
- A change to `tokens.json` or the built-in themes changes the Rust build. CI must run the Rust job when files in
  `packages/ui/src/theme/` change, not only for `crates/**`.
- The core validates against the token list of its own build. A theme file from a newer app with new tokens loses
  those tokens on import, as unknown keys.
- `include_str!` reaches from `crates/desktop-core` into `packages/ui`. As for the built-in themes, this works because
  the crate is never published on its own.
