// The card component of each layout. They take the same props (`GameCardProps`), so the library view swaps one for
// another when `ui.layout` changes.
import type { Component } from 'vue'
import type { Layout } from '../layout'
import CompactCard from './CompactCard.vue'
import HorizontalCard from './HorizontalCard.vue'
import VerticalCard from './VerticalCard.vue'

export const CARDS = {
  horizontal: HorizontalCard,
  vertical: VerticalCard,
  compact: CompactCard,
} as const satisfies Record<Layout, Component>
