<script setup lang="ts">
import { computed, useId } from 'vue'
import { formatDuration } from '../format'
import type { DayPlaytime } from '../models'
import { formatDay, formatRange, type CivilDate, type WeekStart } from './dates'
import { layoutBars } from './layout'

// The daily bar chart (ADR 0023): an SVG that this template draws, from the geometry of `layoutBars`. The numbers
// go into SVG attributes. The colors come from the classes of the style block, and each is a theme token that the
// contrast table covers. There is no chart library, no `style` attribute and no HTML built from text.
//
// The text alternative is the figure's caption and the table under the chart: one sentence, then every day.

const props = defineProps<{
  /** One entry for each day of the range, in order, as `stats_daily` returns them. */
  days: readonly DayPlaytime[]
  weekStart: WeekStart
  /** Today's date in the user's zone, for its label. */
  today: CivilDate | null
}>()

const captionId = useId()

const layout = computed(() =>
  layoutBars(props.days, undefined, undefined, { weekStart: props.weekStart, today: props.today }),
)
const plotHeight = computed(() => layout.value.plot.bottom - layout.value.plot.top)

const seconds = (ms: number): string => formatDuration(ms / 1000)
const totalMs = computed(() => props.days.reduce((sum, day) => sum + Math.max(0, day.ms), 0))
const rangeText = computed(() => {
  const first = props.days[0]
  const last = props.days[props.days.length - 1]
  return first && last ? formatRange({ from: first.date, to: last.date }) : 'no days'
})
const caption = computed(() => `Playtime per day, ${rangeText.value}: ${seconds(totalMs.value)}`)
</script>

<template>
  <figure class="figure">
    <figcaption :id="captionId" class="figure__caption">{{ caption }}</figcaption>
    <svg
      class="chart"
      role="img"
      :aria-labelledby="captionId"
      :viewBox="`0 0 ${layout.width} ${layout.height}`"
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

      <g v-for="label in layout.yLabels" :key="label.value" class="y-label">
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

      <!-- A column for each day. Its tooltip is the whole column, so a day of a few minutes can be pointed at. -->
      <g v-for="bar in layout.bars" :key="bar.date" class="day">
        <title>{{ formatDay(bar.date) }}: {{ seconds(bar.ms) }}</title>
        <rect
          class="hit"
          :x="bar.slotX"
          :y="layout.plot.top"
          :width="bar.slotWidth"
          :height="plotHeight"
        />
        <rect
          v-if="bar.height > 0"
          class="bar"
          :x="bar.x"
          :y="bar.y"
          :width="bar.width"
          :height="bar.height"
        />
      </g>

      <g v-for="label in layout.xLabels" :key="label.date" class="x-label">
        <line
          class="axis"
          :x1="label.x"
          :y1="layout.plot.bottom"
          :x2="label.x"
          :y2="layout.plot.bottom + layout.tick"
        />
        <text
          :class="['label', { 'label--today': label.today }]"
          :x="label.x"
          :y="layout.plot.bottom + layout.tick + 14"
          text-anchor="middle"
        >
          {{ label.text }}
        </text>
      </g>
    </svg>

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
          </tr>
        </thead>
        <tbody>
          <tr v-for="day in days" :key="day.date">
            <th scope="row">{{ formatDay(day.date) }}</th>
            <td>{{ seconds(day.ms) }}</td>
          </tr>
        </tbody>
        <tfoot>
          <tr>
            <th scope="row">Total</th>
            <td>{{ seconds(totalMs) }}</td>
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

/* The size comes from the class. The viewBox keeps the aspect, so the text scales with the chart. */
.chart {
  display: block;
  width: 100%;
  height: auto;
}

/* The axes and their tick marks (ADR 0023: `textMuted` on `surface`, in the contrast table). */
.axis {
  stroke: var(--color-text-muted);
  stroke-width: 1;
  fill: none;
}

/* A bar is `progressStart` on `surface`, which the table asks 3:1 of, as WCAG 1.4.11 does for a graphic. */
.bar {
  fill: var(--color-progress-start);
}

/* No fill, so it draws nothing, but it still takes the pointer, and the column's tooltip shows. */
.hit {
  fill: none;
  pointer-events: all;
}

.label {
  fill: var(--color-text-muted);
  font-size: 11px;
}

.label--today {
  fill: var(--color-text);
  font-weight: 600;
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

.table td {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.table thead th,
.table tfoot th,
.table tfoot td {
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
