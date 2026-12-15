// `pnpm lint:templates`: checks that oxlint cannot do (ADR 0011, frontend.md § Theming and § Security rules).
//
// 1. Every `.vue` template compiles with the `noRawHtml` transform: no `v-html`, no `innerHTML` / `outerHTML` /
//    `srcdoc` bindings.
// 2. Scripts (`.ts`, `.js`, `.vue` script blocks) use no raw-HTML DOM sinks: `innerHTML`, `outerHTML`,
//    `insertAdjacentHTML`, `document.write`.
// 3. Styles (`.css`, `.vue` style blocks) use theme tokens, not literal colors, radii or shadows.
//
// Test files may read `innerHTML` for assertions, so rule 2 skips them. They never ship.
//
// Usage: node packages/ui/build/check-templates.ts [dir ...]   (default: apps packages)
import { readdirSync, readFileSync } from 'node:fs'
import { join, relative } from 'node:path'
import { compileTemplate, parse } from 'vue/compiler-sfc'
import { noRawHtml } from './no-raw-html.ts'

const SKIP_DIRS = new Set([
  'node_modules',
  'dist',
  'target',
  'coverage',
  'src-tauri',
  '.git',
  '.vite',
])
// This folder holds the checks themselves, which name the forbidden sinks.
const SKIP_FILES = new Set(['no-raw-html.ts', 'check-templates.ts'])
// The theme engine is where token values come from, so the style rule does not apply to it.
const THEME_DIR = join('packages', 'ui', 'src', 'theme')

const SCRIPT_SINK = /\b(?:innerHTML|outerHTML|insertAdjacentHTML)\b|\bdocument\.write(?:ln)?\s*\(/
const COLOR_RULES: { pattern: RegExp; message: string }[] = [
  { pattern: /#[0-9a-fA-F]{3,8}\b/, message: 'literal hex color; use a --color-* token' },
  {
    pattern: /\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(/,
    message: 'literal color function; use a --color-* token',
  },
]
// Declarations whose whole value must be a token (or a neutral keyword).
const TOKEN_DECLARATIONS =
  /\b(box-shadow|border(?:-(?:top|bottom)-(?:left|right))?-radius)\s*:\s*([^;}]*)/g
const TOKEN_VALUE = /^(?:none|0|50%|var\(--[\w-]+\))$/

export interface Problem {
  file: string
  line: number
  message: string
}

function isTestFile(path: string): boolean {
  return /\.(?:test|spec)\.[cm]?[jt]s$/.test(path) || path.includes('__tests__')
}

function checkScript(file: string, text: string, firstLine: number, out: Problem[]): void {
  if (isTestFile(file)) return
  text.split('\n').forEach((line, i) => {
    if (SCRIPT_SINK.test(line)) {
      out.push({
        file,
        line: firstLine + i,
        message: 'raw-HTML DOM sink; render text through Vue instead',
      })
    }
  })
}

function checkStyle(file: string, text: string, firstLine: number, out: Problem[]): void {
  if (file.startsWith(THEME_DIR)) return
  // Drop comments but keep line breaks, so line numbers stay right.
  const code = text.replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, ' '))
  code.split('\n').forEach((line, i) => {
    for (const rule of COLOR_RULES) {
      if (rule.pattern.test(line)) out.push({ file, line: firstLine + i, message: rule.message })
    }
    for (const [, property, value] of line.matchAll(TOKEN_DECLARATIONS)) {
      if (!TOKEN_VALUE.test((value ?? '').trim())) {
        const token = property === 'box-shadow' ? '--shadow-* token or none' : '--radius-* token'
        out.push({ file, line: firstLine + i, message: `literal ${property}; use a ${token}` })
      }
    }
  })
}

function checkVue(file: string, source: string, out: Problem[]): void {
  const { descriptor, errors } = parse(source, { filename: file })
  for (const e of errors) {
    const line = 'loc' in e && e.loc ? e.loc.start.line : 1
    out.push({ file, line, message: `parse error: ${e.message}` })
  }
  if (descriptor.template) {
    const result = compileTemplate({
      source: descriptor.template.content,
      filename: file,
      id: file,
      compilerOptions: { nodeTransforms: [noRawHtml] },
    })
    const offset = descriptor.template.loc.start.line - 1
    for (const e of result.errors) {
      if (typeof e === 'string') out.push({ file, line: offset + 1, message: e })
      else out.push({ file, line: offset + (e.loc?.start.line ?? 1), message: e.message })
    }
  }
  for (const block of [descriptor.script, descriptor.scriptSetup]) {
    if (block) checkScript(file, block.content, block.loc.start.line, out)
  }
  for (const block of descriptor.styles) checkStyle(file, block.content, block.loc.start.line, out)
}

export function checkFile(file: string, source: string): Problem[] {
  const out: Problem[] = []
  if (file.endsWith('.vue')) checkVue(file, source, out)
  else if (/\.[cm]?[jt]s$/.test(file) && !file.endsWith('.d.ts')) checkScript(file, source, 1, out)
  else if (file.endsWith('.css')) checkStyle(file, source, 1, out)
  return out
}

function* walk(dir: string): Generator<string> {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) yield* walk(join(dir, entry.name))
    } else if (entry.isFile() && !SKIP_FILES.has(entry.name)) {
      yield join(dir, entry.name)
    }
  }
}

export function checkTree(root: string, dirs: string[]): Problem[] {
  const problems: Problem[] = []
  for (const dir of dirs) {
    for (const path of walk(join(root, dir))) {
      problems.push(...checkFile(relative(root, path), readFileSync(path, 'utf8')))
    }
  }
  return problems
}

if (import.meta.main) {
  const dirs = process.argv.slice(2)
  const problems = checkTree(process.cwd(), dirs.length > 0 ? dirs : ['apps', 'packages'])
  for (const p of problems) console.error(`${p.file}:${p.line}: ${p.message}`)
  if (problems.length > 0) {
    console.error(
      `\n${problems.length} problem(s). See docs/decisions/0011-raw-html-check-in-vue-compiler.md.`,
    )
    process.exit(1)
  }
  console.log('lint:templates: no problems')
}
