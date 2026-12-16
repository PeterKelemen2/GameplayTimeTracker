# 0012: The Dark theme keeps v2's footer colors below AA, for now

**Status:** Superseded by [0017](0017-built-in-dark-and-light-themes.md) (2026-12-16)

## Context

[frontend.md § Accessibility baseline](../architecture/frontend.md#accessibility-baseline) says each theme meets WCAG
AA contrast for body text (4.5:1). The built-in `Dark` theme takes its values from v2
([desktop.md § Themes](../architecture/desktop.md#themes)). Two of its pairs fall short:

- `footerText` (`#DAE4FF`) on `footer` (`#3377A6`): 3.82:1
- `textMuted` (`#9AA3C7`) on `cardStart` (`#414769`): 3.62:1

Both pass the 3:1 level for large text.

## Decision

- `Dark` keeps the v2 values for now, so the theme looks the same to v2 users.
- Text on the footer and muted text on cards must be large text in WCAG terms: at least 18.66 px bold, or 24 px.
  Body-size text does not use these pairs.
- The question comes back when the built-in themes are seeded and the theme editor gets its contrast warnings (M2).

## Consequences

- Until then, `Dark` does not meet the baseline for these two pairs at body size, and the UI works around it with
  text size.
- If M2 changes the values, users who expect v2's exact colors see a small change.
- [ADR 0017](0017-built-in-dark-and-light-themes.md) removed the exception, and the library cards in M2 removed the
  workarounds: the rule that kept muted text off cards in `apps/desktop/src/styles/app.css`, and the forced large text
  of the icon tile. No UI code depends on text size for contrast any more.
