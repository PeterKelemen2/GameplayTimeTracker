# 0023: The stats chart is an SVG that Vue renders, with a table as its text alternative

**Status:** Accepted (2026-12-16)

## Context

The stats page shows playtime per day as a bar chart ([ADR 0022] gives the data: one value per local date, at most
366). The webview has rules that a chart must keep:

- The CSP allows no inline scripts, no `eval` and no inline styles, and the project allows no `style` attributes
  at all ([frontend.md § Security rules](../architecture/frontend.md#security-rules)).
- Components use theme tokens only, and every color pair they draw must be a row of the contrast table
  ([frontend.md § Accessibility baseline](../architecture/frontend.md#accessibility-baseline)).
- Every action works with the keyboard.

Most chart libraries break at least one rule. Canvas libraries (Chart.js) draw pixels that a screen reader cannot
read and that the theme engine cannot recolor without code that reads the tokens back. SVG libraries (ECharts, D3
helpers, ApexCharts) commonly write `style` attributes, and some build functions from strings. All of them add tens to
hundreds of KiB for one bar chart.

## Decision

### Drawing

- The chart is one Vue component that renders an `<svg>` element with a `viewBox`. Vue creates every element from
  the template. There is no chart library, and no code builds SVG or HTML as text.
- **Geometry goes into SVG attributes**: `x`, `y`, `width`, `height` of each `<rect>`, the `x` and `y` of each
  `<text>`, the `x1 … y2` of the axis line. These are presentation geometry, not styles, so the CSP allows them. The
  component computes them in a pure function (`layoutBars(days, width, height)`) that has its own unit tests.
- **Colors come from classes** in the component's `<style scoped>` block, and every class uses a token:

  | Mark                              | Class property                                  | Token                       |
  |-----------------------------------|-------------------------------------------------|-----------------------------|
  | Bar                               | `fill`                                          | `progressStart`             |
  | Axis line and tick marks          | `stroke`                                        | `textMuted`                 |
  | Axis labels (dates, hours)        | `fill`                                          | `textMuted`                 |
  | Today's date label                | `fill`                                          | `text`                      |

- The chart sits on `background` or `surface`, never on a card gradient. Each pair above is already a row of the
  table: `text` and `textMuted` on `background` and `surface` at 4.5:1, and `progressStart` on them at 3:1, which is
  what WCAG 1.4.11 asks of a bar. **No new pair is needed**, so `contrast.ts` and the frontend.md
  table do not change. A test like `cards/contrast.test.ts` fails if the chart's style block uses a color that no
  listed pair covers.
- There are no grid lines, no gradients, no opacity and no hover fill. Each of those would draw a color that the
  table does not cover. The value of a bar is in its `<title>` (the system tooltip) and in the table below.
- The y axis has at most five labels, in whole hours or minutes, chosen by a pure function. The x axis labels every
  day up to 14 days, then weeks (the first day of each week by `stats.week_start`), then months.
- The SVG keeps its aspect through the `viewBox`; its width and height come from classes. Reduced motion does not
  matter: the chart has no animation.

### Text alternative and keyboard

- The chart and the table are one `<figure>`. The `<figcaption>` names the range and the total, for example
  "Playtime per day, 1 to 30 November: 41 h 20 min".
- The `<svg>` has `role="img"` and `aria-labelledby` pointing at the caption. Its bars are not separate elements for
  assistive technology, and the chart is not a tab stop: a screen reader user reads one sentence, then the table.
- Under the chart, a **Show as table** disclosure (a `<details>` element, open or closed by the user) holds a real
  `<table>`: one row per day with the date and the time played, plus a total row. Days with no playtime are listed
  too, so the table matches the chart. A `<caption>` repeats the range.
- All data is reachable from the keyboard through the table. The range controls (previous, next, week, month, year,
  game filter) are ordinary buttons and a select above the chart.
- The time format is the one the library cards use (`format.ts`), so the same time reads the same everywhere.

### No library

- A bar chart is a few rectangles and labels. The layout and the axis functions are small pure TypeScript, and the
  tests cover them without a DOM.
- No new dependency has to be checked against the CSP, the template check of [ADR 0011] and the token rules, now or on
  each update.

## Consequences

- The chart follows the theme live, because its colors are CSS custom properties.
- The contrast checks of the built-in themes and of the theme editor already cover the chart.
- Hover gives only the system tooltip of `<title>`. There is no custom tooltip, and nothing that only a mouse can
  reach.
- Other chart types (stacked by game, weekly sums, heat maps) need their own pairs and their own work. A stacked chart
  needs a set of series colors, which the token list does not have yet.

[ADR 0011]: 0011-raw-html-check-in-vue-compiler.md
[ADR 0022]: 0022-time-zones-and-dst-for-stats.md
