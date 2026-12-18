<script setup lang="ts">
// The daily stacked bar chart (ADR 0023): an SVG that this template draws, from the geometry of `layoutStack`. The
// numbers go into SVG attributes. The colors come from the classes of the style block, and each is a theme token that
// the contrast table covers. There is no chart library, no `style` attribute and no HTML built from text.
// The text alternative is the caption and the table under the chart.
import { computed, useId } from 'vue'
import type { DailyStatsDay } from '../api/bindings'
import { formatDay, formatDuration } from '../format'
import {
  CHART_HEIGHT,
  CHART_WIDTH,
  layoutStack,
  OTHER,
  SERIES_COLORS,
  topGames,
} from '../stats/layout'

const props = defineProps<{
  days: readonly DailyStatsDay[]
  /** Game names by user game ID. */
  gameNames: ReadonlyMap<string, string>
}>()

const captionId = useId()
const top = computed(() => topGames(props.days))
const layout = computed(() => layoutStack(props.days, top.value))
const hasOther = computed(() =>
  layout.value.bars.some((b) => b.segments.some((s) => s.series === SERIES_COLORS)),
)

const nameOfSeries = (series: number): string =>
  series === SERIES_COLORS
    ? 'Other games'
    : (props.gameNames.get(top.value[series] ?? OTHER) ?? 'Unknown game')

const legend = computed(() => [
  ...top.value.map((_, series) => ({ series, name: nameOfSeries(series) })),
  ...(hasOther.value ? [{ series: SERIES_COLORS, name: nameOfSeries(SERIES_COLORS) }] : []),
])

const totalSeconds = computed(() => layout.value.bars.reduce((sum, b) => sum + b.total, 0))
const rangeText = computed(() => {
  const first = props.days[0]
  const last = props.days[props.days.length - 1]
  return first && last ? `${formatDay(first.date)} to ${formatDay(last.date)}` : 'no days'
})
const caption = computed(
  () => `Playtime per day, ${rangeText.value}: ${formatDuration(totalSeconds.value)}`,
)

function describeDay(bar: {
  total: number
  segments: { series: number; seconds: number }[]
}): string {
  return bar.segments
    .toReversed()
    .map((s) => `${nameOfSeries(s.series)} ${formatDuration(s.seconds)}`)
    .join(', ')
}
</script>

<template>
  <figure class="figure">
    <figcaption :id="captionId" class="figure__caption">{{ caption }}</figcaption>
    <svg
      class="chart"
      role="img"
      :aria-labelledby="captionId"
      :viewBox="`0 0 ${CHART_WIDTH} ${CHART_HEIGHT}`"
    >
      <line
        class="axis"
        :x1="layout.plot.left"
        :y1="layout.plot.top"
        :x2="layout.plot.left"
        :y2="layout.plot.bottom"
      />
      <line
        class="axis"
        :x1="layout.plot.left"
        :y1="layout.plot.bottom"
        :x2="layout.plot.right"
        :y2="layout.plot.bottom"
      />
      <g v-for="label in layout.yLabels" :key="label.value">
        <line
          class="axis"
          :x1="layout.plot.left - layout.tick"
          :y1="label.y"
          :x2="layout.plot.left"
          :y2="label.y"
        />
        <text
          class="label"
          :x="layout.plot.left - layout.tick - 4"
          :y="label.y + 4"
          text-anchor="end"
        >
          {{ label.label }}
        </text>
      </g>

      <!-- A column per day. Its tooltip is the whole column, so a day of a few minutes can be pointed at. -->
      <g v-for="bar in layout.bars" :key="bar.date" class="day">
        <title>{{ formatDay(bar.date) }}: {{ formatDuration(bar.total) }}</title>
        <rect
          class="hit"
          :x="bar.slotX"
          :y="layout.plot.top"
          :width="bar.slotWidth"
          :height="layout.plotHeight"
        />
        <rect
          v-for="segment in bar.segments"
          :key="segment.series"
          :class="['bar', `bar--${segment.series}`]"
          :x="bar.x"
          :y="segment.y"
          :width="bar.width"
          :height="segment.height"
        />
      </g>

      <g v-for="label in layout.xLabels" :key="label.date">
        <line
          class="axis"
          :x1="label.x"
          :y1="layout.plot.bottom"
          :x2="label.x"
          :y2="layout.plot.bottom + layout.tick"
        />
        <text
          class="label"
          :x="label.x"
          :y="layout.plot.bottom + layout.tick + 14"
          text-anchor="middle"
        >
          {{ formatDay(label.date) }}
        </text>
      </g>
    </svg>

    <ul class="legend">
      <li v-for="entry in legend" :key="entry.series">
        <span :class="['swatch', `swatch--${entry.series}`]" aria-hidden="true"></span>
        {{ entry.name }}
      </li>
    </ul>

    <details class="figure__table">
      <summary>Show as table</summary>
      <table class="table">
        <caption>
          Playtime per day,
          {{ rangeText }}
        </caption>
        <thead>
          <tr>
            <th scope="col">Date</th>
            <th scope="col">Time played</th>
            <th scope="col">Games</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="bar in layout.bars" :key="bar.date">
            <th scope="row">{{ formatDay(bar.date) }}</th>
            <td>{{ formatDuration(bar.total) }}</td>
            <td>{{ describeDay(bar) }}</td>
          </tr>
        </tbody>
        <tfoot>
          <tr>
            <th scope="row">Total</th>
            <td>{{ formatDuration(totalSeconds) }}</td>
            <td></td>
          </tr>
        </tfoot>
      </table>
    </details>
  </figure>
</template>

<style scoped>
.figure {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  margin: 0;
}

.figure__caption {
  font-weight: 600;
}

.chart {
  display: block;
  width: 100%;
  height: auto;
}

.axis {
  stroke: var(--color-text-muted);
  stroke-width: 1;
  fill: none;
}

.hit {
  fill: none;
  pointer-events: all;
}

.label {
  fill: var(--color-text-muted);
  font-size: 11px;
}

/* One color per game, from tokens that the contrast table asks 3:1 of on the surface. A thin line in the
   surface color separates the stacked parts. */
.bar {
  stroke: var(--color-surface);
  stroke-width: 1;
}
.bar--0,
.swatch--0 {
  fill: var(--color-progress-start);
  background: var(--color-progress-start);
}
.bar--1,
.swatch--1 {
  fill: var(--color-running);
  background: var(--color-running);
}
.bar--2,
.swatch--2 {
  fill: var(--color-button);
  background: var(--color-button);
}
.bar--3,
.swatch--3 {
  fill: var(--color-progress-end);
  background: var(--color-progress-end);
}
.bar--4,
.swatch--4 {
  fill: var(--color-text-muted);
  background: var(--color-text-muted);
}

.legend {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.swatch {
  display: inline-block;
  width: 0.75rem;
  height: 0.75rem;
  margin-right: 0.25rem;
  border-radius: var(--radius-sm);
}

.figure__table summary {
  width: fit-content;
  cursor: pointer;
}

.table {
  width: 100%;
  margin-top: 0.5rem;
  border-collapse: collapse;
}

.table caption {
  padding-bottom: 0.5rem;
  text-align: left;
  color: var(--color-text-muted);
}

.table th,
.table td {
  padding: 0.25rem 0.5rem;
  text-align: left;
  font-weight: normal;
}

.table thead th,
.table tfoot th {
  font-weight: 600;
}

.table thead th {
  border-bottom: 1px solid var(--color-text-muted);
}

.table tfoot th,
.table tfoot td {
  border-top: 1px solid var(--color-text-muted);
}
</style>
