// Finds elements the way a person does: a button by its name, a field by its label.
import { DOMWrapper } from '@vue/test-utils'

const clean = (text: string | null | undefined): string => (text ?? '').replace(/\s+/g, ' ').trim()
const nameOf = (element: Element): string =>
  element.getAttribute('aria-label') ?? clean(element.textContent)
const matches = (text: string, wanted: string | RegExp): boolean =>
  typeof wanted === 'string' ? text === wanted : wanted.test(text)

function only<T extends Element>(found: T[], what: string): DOMWrapper<T> {
  if (found.length !== 1) throw new Error(`Expected one ${what}, found ${found.length}`)
  return new DOMWrapper(found[0] as T)
}

/** The one button with this accessible name (its `aria-label`, or else its text). */
export function button(name: string | RegExp, root: ParentNode = document.body) {
  const all = [...root.querySelectorAll('button')]
  return only(
    all.filter((b) => matches(nameOf(b), name)),
    `button "${name}"`,
  )
}

export const hasButton = (name: string | RegExp, root: ParentNode = document.body): boolean =>
  [...root.querySelectorAll('button')].some((b) => matches(nameOf(b), name))

/** The input, select or textarea that the label with this text names. */
export function field(label: string | RegExp, root: ParentNode = document.body) {
  const labels = [...root.querySelectorAll('label')].filter((l) =>
    matches(clean(l.textContent), label),
  )
  const target = only(labels, `label "${label}"`).attributes('for')
  return only([...root.querySelectorAll(`[id="${target}"]`)], `field of label "${label}"`)
}

/** The alerts on the page, as text. */
export const alerts = (root: ParentNode = document.body): string[] =>
  [...root.querySelectorAll('[role="alert"]')].map((a) => clean(a.textContent))

export const text = (root: ParentNode = document.body): string =>
  clean((root as Element).textContent ?? document.body.textContent)

export const link = (name: string | RegExp, root: ParentNode = document.body) =>
  only(
    [...root.querySelectorAll('a')].filter((a) => matches(nameOf(a), name)),
    `link "${name}"`,
  )
