import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const read = (relative: string): string => readFileSync(join(import.meta.dirname, relative), 'utf8')

/**
 * The classes that the views share, as one text: `@gtt/ui`'s stylesheet (typography, buttons, form fields, messages,
 * panels and rows) and the desktop's own `app.css` (the page layout). The contrast tests check both.
 */
export const sharedCss = (): string =>
  `${read('../../../../packages/ui/src/styles/components.css')}\n${read('../styles/app.css')}`
