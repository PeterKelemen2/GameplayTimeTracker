import { describe, expect, it } from 'vitest'
import { checkFile } from './check-templates.ts'

const sfc = (template: string, rest = '') => `<template>\n${template}\n</template>\n${rest}`
const style = (css: string) => `<template><p /></template>\n<style scoped>\n${css}\n</style>\n`
const messages = (file: string, source: string) => checkFile(file, source).map((p) => p.message)

describe('template check (noRawHtml)', () => {
  it.each([
    ['v-html', '<div v-html="html"></div>'],
    ['bound innerHTML', '<div :innerHTML="html"></div>'],
    ['kebab-case inner-html', '<div :inner-html="html"></div>'],
    ['long-form outerHTML', '<div v-bind:outerHTML="html"></div>'],
    ['.prop shorthand', '<div .innerHTML="html"></div>'],
    ['static innerHTML attribute', '<div innerHTML="<b>x</b>"></div>'],
    ['srcdoc', '<iframe :srcdoc="html"></iframe>'],
    ['nested element', '<ul><li><span v-html="x" /></li></ul>'],
  ])('rejects %s', (_, template) => {
    const problems = checkFile('apps/x/src/A.vue', sfc(template))
    expect(problems).toHaveLength(1)
    expect(problems[0]?.message).toMatch(/ADR 0011/)
    expect(problems[0]?.line).toBe(2)
  })

  it('accepts ordinary templates', () => {
    const source = sfc('<div :title="name" :class="{ a: b }">{{ name }}<a :href="url">x</a></div>')
    expect(checkFile('apps/x/src/A.vue', source)).toEqual([])
  })

  it('reports the line inside the file, not inside the template', () => {
    const source =
      '<script setup lang="ts">\nconst a = 1\n</script>\n\n<template>\n  <p>ok</p>\n  <p v-html="a" />\n</template>\n'
    expect(checkFile('apps/x/src/A.vue', source).map((p) => p.line)).toEqual([7])
  })
})

describe('script check', () => {
  it.each([
    'el.innerHTML = s',
    'el.outerHTML = s',
    "el.insertAdjacentHTML('beforeend', s)",
    'document.write(s)',
  ])('rejects %s', (line) => {
    expect(messages('packages/ui/src/x.ts', `const a = 1\n${line}\n`)).toHaveLength(1)
  })

  it('checks script blocks in .vue files', () => {
    expect(
      messages('apps/x/src/A.vue', '<script setup lang="ts">\nel.innerHTML = s\n</script>\n'),
    ).toHaveLength(1)
  })

  it('skips test files, which may read innerHTML in assertions', () => {
    expect(messages('apps/x/src/A.test.ts', 'expect(el.innerHTML).toBe("")\n')).toEqual([])
  })

  it('accepts textContent', () => {
    expect(messages('apps/x/src/a.ts', 'el.textContent = s\n')).toEqual([])
  })
})

describe('style token check', () => {
  it.each([
    ['hex color', 'p { color: #fff; }'],
    ['rgb()', 'p { background: rgb(0 0 0 / 50%); }'],
    ['literal shadow', 'p { box-shadow: 0 2px 4px black; }'],
    ['literal radius', 'p { border-radius: 6px; }'],
    ['corner radius', 'p { border-top-left-radius: 6px; }'],
  ])('rejects %s', (_, css) => {
    expect(messages('apps/x/src/A.vue', style(css))).toHaveLength(1)
  })

  it.each([
    'p { color: var(--color-text); }',
    'p { box-shadow: var(--shadow-card); }',
    'p { box-shadow: none; }',
    'p { border-radius: var(--radius-md); }',
    'p { border-radius: 50%; }',
    '/* #fff in a comment */ p { color: currentColor; }',
  ])('accepts %s', (css) => {
    expect(messages('apps/x/src/A.vue', style(css))).toEqual([])
  })

  it('checks .css files and exempts the theme engine', () => {
    expect(messages('apps/x/src/base.css', 'p { color: #000; }')).toHaveLength(1)
    expect(messages('packages/ui/src/theme/base.css', 'p { color: #000; }')).toEqual([])
  })
})
