// Vue compiler transform that rejects raw HTML in templates (ADR 0011).
//
// Vue escapes interpolated text. A template can still insert markup through:
// - the `v-html` directive
// - an `innerHTML` / `outerHTML` / `srcdoc` attribute or binding
// - a raw-HTML DOM sink written inside an expression (`:ref="(el) => (el.innerHTML = h)"`, an event handler, a
//   `v-bind="{ innerHTML: h }"` object)
// - a dynamic binding name (`:[name]="h"`), which cannot be checked
// - `<component is="script">` and similar elements that Vue refuses as plain tags
// This transform turns each of those into a compile error, so `vite build` and `pnpm lint:templates` fail.
import type { SFCTemplateCompileOptions } from 'vue/compiler-sfc'

// `vue/compiler-sfc` does not re-export compiler-core's NodeTransform type, so derive it from the options it accepts.
type CompilerOptions = NonNullable<SFCTemplateCompileOptions['compilerOptions']>
type NodeTransform = NonNullable<CompilerOptions['nodeTransforms']>[number]
type Loc = Parameters<NodeTransform>[0]['loc']

// Values of compiler-core's NodeTypes enum, written as plain numbers: the enum is a `const enum`, and
// `verbatimModuleSyntax` does not allow importing it as a value.
const ELEMENT = 1
const INTERPOLATION = 5
const ATTRIBUTE = 6
const DIRECTIVE = 7
const SIMPLE_EXPRESSION = 4

/**
 * DOM APIs that parse a string as HTML. Shared with the script check in check-templates.ts. Written so that this
 * file does not name them literally, because that check scans the repository's sources.
 */
export const HTML_SINK = new RegExp(
  [
    '\\b(?:inner|outer)HTML\\b',
    '\\bsrcdoc\\b',
    '\\binsertAdjacentHTML\\b',
    '\\bcreateContextualFragment\\b',
    '\\b(?:set|parse)HTMLUnsafe\\b',
    '\\bDOMParser\\b',
    '\\bexecCommand\\b',
    '\\bdocument\\.write(?:ln)?\\s*\\(',
  ].join('|'),
)

/** Lower-case, with dashes removed: `inner-html`, `innerHTML` and `INNERHTML` all become `innerhtml`. */
function normalize(name: string): string {
  return name.replace(/-/g, '').toLowerCase()
}

const FORBIDDEN_NAMES = new Set(['innerhtml', 'outerhtml', 'srcdoc'])
/** Elements Vue refuses as plain tags, but `<component :is>` would still create. */
const FORBIDDEN_IS = /^\s*['"`]?\s*(?:script|style|iframe|object|embed)\s*['"`]?\s*$/i

function report(context: Parameters<NodeTransform>[1], loc: Loc, problem: string): void {
  const error = new SyntaxError(
    `${problem}: it can insert raw HTML, an XSS risk. Render text with {{ }} instead (ADR 0011).`,
  ) as SyntaxError & { code: number; loc: Loc }
  // A code outside Vue's own error range, so Vue never maps it to one of its messages.
  error.code = 1000
  error.loc = loc
  context.onError(error)
}

export const noRawHtml: NodeTransform = (node, context) => {
  if (node.type === INTERPOLATION) {
    if (HTML_SINK.test(node.loc.source)) report(context, node.loc, 'a raw-HTML DOM API in {{ }}')
    return
  }
  if (node.type !== ELEMENT) return
  const isComponentTag = node.tag === 'component'
  for (const prop of node.props) {
    if (prop.type === ATTRIBUTE) {
      if (FORBIDDEN_NAMES.has(normalize(prop.name))) {
        report(context, prop.loc, `the \`${prop.name}\` attribute is not allowed`)
      } else if (
        isComponentTag &&
        prop.name === 'is' &&
        FORBIDDEN_IS.test(prop.value?.content ?? '')
      ) {
        report(context, prop.loc, `\`<component is="${prop.value?.content}">\` is not allowed`)
      }
      continue
    }
    if (prop.type !== DIRECTIVE) continue
    const arg = prop.arg?.type === SIMPLE_EXPRESSION ? prop.arg : undefined
    if (prop.name === 'html') {
      report(context, prop.loc, '`v-html` is not allowed')
    } else if (prop.name === 'bind' && arg !== undefined && !arg.isStatic) {
      report(context, prop.loc, 'a dynamic binding name (`:[name]`) is not allowed')
    } else if (
      prop.name === 'bind' &&
      arg !== undefined &&
      FORBIDDEN_NAMES.has(normalize(arg.content))
    ) {
      report(context, prop.loc, `binding \`${arg.content}\` is not allowed`)
    } else if (
      isComponentTag &&
      prop.name === 'bind' &&
      arg?.content === 'is' &&
      FORBIDDEN_IS.test(prop.exp?.loc.source ?? '')
    ) {
      report(context, prop.loc, `\`<component :is="${prop.exp?.loc.source}">\` is not allowed`)
    } else if (HTML_SINK.test(prop.loc.source)) {
      // The raw source of the whole directive, so compiler rewrites of the expression cannot hide it.
      report(context, prop.loc, 'a raw-HTML DOM API in a directive expression')
    }
  }
}
