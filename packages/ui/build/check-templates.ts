// `pnpm lint:templates`: checks that oxlint cannot do (ADR 0011, frontend.md § Theming and § Security rules).
//
// 1. Every `.vue` template compiles with the `noRawHtml` transform (see no-raw-html.ts for what it rejects). A
//    template must be inline HTML: `<template src>` and template languages are refused, because this check could
//    not see them.
// 2. Scripts (`.ts`, `.tsx`, `.js`, `.jsx`, `.vue` script blocks) use no raw-HTML DOM API (HTML_SINK).
// 3. Styles (`.css`, `.vue` style blocks) use theme tokens, not literal colors, radii or shadows.
// 4. `.html` pages have no inline scripts, styles, `style` attributes or event-handler attributes. Tauri would add
//    a CSP hash for an inline script in the bundled page, so the desktop CSP would not stop one.
//
// Test files may read HTML in assertions, so rule 2 skips them. They never ship.
//
// Usage: node packages/ui/build/check-templates.ts [dir ...]   (default: apps packages)
import { readdirSync, readFileSync } from 'node:fs'
import { join, sep } from 'node:path'
import { compileTemplate, parse } from 'vue/compiler-sfc'
import { HTML_SINK, noRawHtml } from './no-raw-html.ts'

// Skipped wherever they appear.
const SKIP_ANYWHERE = new Set(['node_modules', '.git'])
// Build output, skipped only directly inside a package (next to its package.json).
const SKIP_IN_PACKAGE = new Set(['dist', 'coverage', '.vite'])
// Repo-relative paths that are skipped: the Tauri crate (Rust, icons, generated schemas) and the checks
// themselves, which describe the forbidden APIs.
const SKIP_PATHS = new Set([
  'apps/desktop/src-tauri',
  'packages/ui/build/no-raw-html.ts',
  'packages/ui/build/check-templates.ts',
])
// The theme engine is where token values come from, so the style rule does not apply to it.
const THEME_DIR = 'packages/ui/src/theme/'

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
  return /\.(?:test|spec)\.[cm]?[jt]sx?$/.test(path) || path.split('/').includes('__tests__')
}

function checkScript(file: string, text: string, firstLine: number, out: Problem[]): void {
  if (isTestFile(file)) return
  text.split('\n').forEach((line, i) => {
    if (HTML_SINK.test(line)) {
      out.push({
        file,
        line: firstLine + i,
        message: 'raw-HTML DOM API; render text through Vue instead',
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
  const template = descriptor.template
  if (template && (template.src !== undefined || (template.lang ?? 'html') !== 'html')) {
    out.push({
      file,
      line: template.loc.start.line,
      message: 'only inline HTML templates are allowed (no src, no lang), so they can be checked',
    })
  } else if (template) {
    const result = compileTemplate({
      source: template.content,
      filename: file,
      id: file,
      compilerOptions: { nodeTransforms: [noRawHtml] },
    })
    const offset = template.loc.start.line - 1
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

const INLINE_SCRIPT = /<script\b(?![^>]*\ssrc\s*=)[^>]*>/i
const HTML_RULES: { pattern: RegExp; message: string }[] = [
  { pattern: INLINE_SCRIPT, message: 'inline <script>; load scripts from files' },
  { pattern: /<style\b/i, message: 'inline <style>; use a stylesheet' },
  { pattern: /\sstyle\s*=/i, message: 'style attribute; use a class' },
  { pattern: /\son[a-z]+\s*=/i, message: 'event-handler attribute; use a script file' },
]

function checkHtml(file: string, source: string, out: Problem[]): void {
  source.split('\n').forEach((line, i) => {
    for (const rule of HTML_RULES) {
      if (rule.pattern.test(line)) out.push({ file, line: i + 1, message: rule.message })
    }
  })
}

export function checkFile(file: string, source: string): Problem[] {
  const out: Problem[] = []
  if (file.endsWith('.vue')) checkVue(file, source, out)
  else if (/\.[cm]?[jt]sx?$/.test(file) && !file.endsWith('.d.ts'))
    checkScript(file, source, 1, out)
  else if (file.endsWith('.css')) checkStyle(file, source, 1, out)
  else if (file.endsWith('.html')) checkHtml(file, source, out)
  return out
}

const toPosix = (path: string): string => path.split(sep).join('/')

function* walk(root: string, dir: string): Generator<string> {
  const entries = readdirSync(join(root, dir), { withFileTypes: true })
  const isPackage = entries.some((e) => e.isFile() && e.name === 'package.json')
  for (const entry of entries) {
    const path = join(dir, entry.name)
    if (SKIP_PATHS.has(toPosix(path))) continue
    if (entry.isDirectory()) {
      if (SKIP_ANYWHERE.has(entry.name) || (isPackage && SKIP_IN_PACKAGE.has(entry.name))) continue
      yield* walk(root, path)
    } else if (entry.isFile()) {
      yield path
    }
  }
}

export function checkTree(root: string, dirs: string[]): Problem[] {
  const problems: Problem[] = []
  for (const dir of dirs) {
    for (const path of walk(root, dir)) {
      problems.push(...checkFile(toPosix(path), readFileSync(join(root, path), 'utf8')))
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
