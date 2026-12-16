// The first day of a week (`stats.week_start`, desktop.md § Settings). The core stores and validates the value; the
// stats page cuts its week range at it, and the chart labels the first day of each week.
import { computed } from 'vue'
import { useSettings } from '../stores'
import { DEFAULT_WEEK_START, isWeekStart, type WeekStart } from './dates'

/** The name and the help text of each choice, for the settings page. */
export const WEEK_START_OPTIONS: readonly { value: WeekStart; label: string; help: string }[] = [
  { value: 'monday', label: 'Monday', help: 'A week runs from Monday to Sunday.' },
  { value: 'sunday', label: 'Sunday', help: 'A week runs from Sunday to Saturday.' },
  { value: 'saturday', label: 'Saturday', help: 'A week runs from Saturday to Friday.' },
]

/**
 * The week start the settings hold. Before the settings load, or for a value this build does not know (a newer
 * version stored it), the default shows.
 */
export function useWeekStart() {
  const settings = useSettings()
  return computed<WeekStart>(() => {
    const value = settings.state.values['stats.week_start']
    return isWeekStart(value) ? value : DEFAULT_WEEK_START
  })
}
