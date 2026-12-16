# 0017: The built-in themes are Dark and Light, a new install follows the OS, and both meet AA

**Status:** Accepted (2026-12-16). Supersedes [ADR 0012](0012-dark-footer-contrast-accepted.md).

## Context

The design ported v2's two built-in themes, `Dark` and `Pink` ([desktop.md § Themes](../architecture/desktop.md#themes)).
Both are dark themes. There is no light theme, and the app ignores the OS light or dark setting.

[ADR 0012](0012-dark-footer-contrast-accepted.md) let `Dark` keep two v2 color pairs below WCAG AA for body text:

- `footerText` (`#DAE4FF`) on `footer` (`#3377A6`): 3.82:1
- `textMuted` (`#9AA3C7`) on `cardStart` (`#414769`): 3.62:1

It said the question comes back in M2, when the built-in themes are seeded.

No release has seeded a theme yet. `theme_profile` arrives in M2, so no install has a built-in `Pink` to migrate.

## Decision

### Built-in themes

The built-in themes are `Dark` and `Light`. `Pink` is no longer built in.

- Both are read-only and re-seeded on upgrade, as before. Each has a fixed UUID, so seeding and the System mode
  always find the same row.
- Both theme documents are JSON files in `packages/ui/src/theme/builtin/` (`dark.json`, `light.json`). The UI imports
  them, and `desktop-core` embeds them with `include_str!`. They are the single source for both sides. A test checks
  that the defaults in `tokens.ts` equal `dark.json`.

### Dark meets AA

`Dark` keeps v2's values except for two tokens:

| Token       | v2        | Now       | Pair that now passes                |
|-------------|-----------|-----------|-------------------------------------|
| `footer`    | `#3377A6` | `#2C6893` | `footerText` on `footer`: 4.71:1    |
| `textMuted` | `#9AA3C7` | `#B0B8D9` | `textMuted` on `cardStart`: 4.59:1  |

### Light

`Light` uses the same blue-violet and cyan hues as `Dark`, inverted. Its text color is Dark's background.

| Token            | Value     | Token            | Value     |
|------------------|-----------|------------------|-----------|
| `background`     | `#F3F5FA` | `surface`        | `#FFFFFF` |
| `border`         | `#C9CFE0` | `focusRing`      | `#3D5FD0` |
| `text`           | `#1E2030` | `textMuted`      | `#555C7C` |
| `cardStart`      | `#FFFFFF` | `cardEnd`        | `#E4E8F4` |
| `running`        | `#23692A` |                  |           |
| `progressStart`  | `#3F5FC4` | `progressEnd`    | `#5B66C9` |
| `button`         | `#0E7490` | `buttonText`     | `#FFFFFF` |
| `buttonPositive` | `#2E7D32` | `buttonNegative` | `#C62828` |
| `footer`         | `#2F5F8A` | `footerText`     | `#FFFFFF` |
| `shadow`         | `#1E2030` | `shadowStrength` | `0.15`    |

Shape, the other effects and motion take the same values as `Dark`.

The UI uses `button` as the link color and `running` as text, and one `buttonText` serves all three button fills.
Dark's bright cyan and lime would be unreadable on a light background. `Light` therefore uses deep fills with white
labels.

### Contrast pairs

Every built-in theme meets the pairs in
[frontend.md § Accessibility baseline](../architecture/frontend.md#accessibility-baseline), with no exceptions. The
pairs are data next to `tokens.ts`. A test checks both built-in themes against them, and the theme editor uses the
same list for its warnings. The tightest pair is `textMuted` on `cardStart` in `Dark`, at 4.59:1.

### A new install follows the OS

- `local_users.active_theme_profile_id = NULL` means **System**: the app shows `Dark` or `Light`, whichever matches
  the OS setting, and switches when the OS setting changes. A new install starts in System mode.
- When the user picks a theme, it is pinned. The theme picker has a **System** entry that sets the value back to
  `NULL`.
- The shell reads the OS setting from Tauri's window `theme()` and `ThemeChanged` event, not from the webview's
  `prefers-color-scheme`. The same value drives the native title bar. When the OS setting is unknown, System shows
  `Dark`.

### Native controls

- The theme engine sets `color-scheme` on `:root` from the theme's background. A background with a relative
  luminance above 0.179 (where black text has more contrast than white text) is `light`; any other is `dark`.
  Scrollbars, selects and other native controls then match every theme, including custom ones.
- The shell sets the native window theme to the same value. In System mode it sets none, and the OS decides.
- The window's background color comes from the active theme before the window is shown, so a `Light` user never
  sees a dark frame first.

### Missing tokens

A token missing from a theme document takes its value from the built-in theme with the same `color-scheme`. Before,
it always came from `Dark`. The rule applies to the validator, to imported theme files and to the v2 importer. A
light custom v2 theme then gets a light surface, border and button text, not Dark's.

### v2 import

- v2 themes named `Dark` or `Light` are imported as `Dark (v2)` and `Light (v2)`. `Pink` no longer clashes with a
  built-in theme, so it keeps its name.
- The importer pins the theme that was current in v2, which ends System mode.

## Consequences

- Users who expect v2's exact `Dark` see a slightly darker footer and lighter muted text. Nothing else changes.
- Body text no longer needs the large-text workarounds ADR 0012 required. Footer text and muted card text may use
  any size.
- A user who liked `Pink` gets it back only by importing it from v2, or as a custom theme.
- `include_str!` from `crates/desktop-core` into `packages/ui` crosses the workspace. This works because the crate is
  never published on its own.
- On Linux, Tauri reads the OS setting through GTK, which some desktops do not report well. System mode must be
  tested on KDE and GNOME. If the setting is wrong there, the user can still pin a theme.
- Until the M2 theme packages land, `tokens.ts` still holds v2's `footer` and `textMuted`. Those packages change the
  defaults along with the seeding. They also remove the ADR 0012 workarounds in the UI: the rule in
  `apps/desktop/src/styles/app.css` that keeps muted text off cards, and the forced large text in `GameCard.vue`.
