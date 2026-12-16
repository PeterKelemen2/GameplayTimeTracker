// The library layout (`ui.layout`, frontend.md § Layouts). The core stores and validates the value; the UI maps it
// to a card component and to the grid that suits that card.
import { computed } from 'vue'
import { useSettings } from '../stores'

export const LAYOUTS = ['horizontal', 'vertical', 'compact'] as const
export type Layout = (typeof LAYOUTS)[number]

/** What a new install shows. The core's registry has the same default. */
export const DEFAULT_LAYOUT: Layout = 'horizontal'

/** The name and the help text of each layout, for the settings page. */
export const LAYOUT_OPTIONS: readonly { value: Layout; label: string; help: string }[] = [
  {
    value: 'horizontal',
    label: 'Horizontal',
    help: 'A wide row for each game, with its hero image on the right.',
  },
  {
    value: 'vertical',
    label: 'Vertical',
    help: 'A tall tile for each game, with its hero image on top.',
  },
  {
    value: 'compact',
    label: 'Compact',
    help: 'One line for each game, for a long list.',
  },
]

export function isLayout(value: unknown): value is Layout {
  return LAYOUTS.some((layout) => layout === value)
}

/**
 * The layout the settings hold. Before the settings load, or for a value this build does not know (a newer
 * version stored it), the default shows.
 */
export function useLayout() {
  const settings = useSettings()
  return computed<Layout>(() => {
    const value = settings.state.values['ui.layout']
    return isLayout(value) ? value : DEFAULT_LAYOUT
  })
}
