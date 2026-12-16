// The hero for a game that has none (desktop.md § Assets, source 4: "Default images"). It is no picture file: it is
// the theme's own card background, a gradient from `colors.cardStart` to `colors.cardEnd` (a flat `cardStart` when
// the theme turns gradients off), so every theme, built-in or custom, gets a matching one and nothing is bundled
// that a theme cannot change.
//
// Text that sits on it needs no new contrast pair: the card tokens are already in the pair table of
// frontend.md § Accessibility baseline (`text` and `textMuted` on `cardStart` and `cardEnd`).
//
// The icon needs no bundled fallback either: `GameIcon` draws the game's first letter on a tile.

/** The last layer of a `background` shorthand. A flat colour is valid there, which an image property would refuse. */
export const DEFAULT_HERO = 'var(--card-background)'
