// Vue compiler transform that rejects raw HTML in templates (ADR 0011).
//
// Vue escapes interpolated text. The only ways a template can insert markup are the `v-html` directive and binding
// `innerHTML` / `outerHTML` (or `srcdoc` on an iframe) as an attribute or DOM property. This transform turns each of
// those into a compile error, so `vite build` and `pnpm lint:templates` fail.
import type { SFCTemplateCompileOptions } from 'vue/compiler-sfc'

// `vue/compiler-sfc` does not re-export compiler-core's NodeTransform type, so derive it from the options it accepts.
type CompilerOptions = NonNullable<SFCTemplateCompileOptions['compilerOptions']>
type NodeTransform = NonNullable<CompilerOptions['nodeTransforms']>[number]

// Values of compiler-core's NodeTypes enum, written as plain numbers: the enum is a `const enum`, and
// `verbatimModuleSyntax` does not allow importing it as a value.
const ELEMENT = 1
const ATTRIBUTE = 6
const DIRECTIVE = 7
const SIMPLE_EXPRESSION = 4

/** Lower-case, with dashes removed: `inner-html`, `innerHTML` and `INNERHTML` all become `innerhtml`. */
function normalize(name: string): string {
  return name.replace(/-/g, '').toLowerCase()
}

const FORBIDDEN = new Set(['innerhtml', 'outerhtml', 'srcdoc'])

export const noRawHtml: NodeTransform = (node, context) => {
  if (node.type !== ELEMENT) return
  for (const prop of node.props) {
    let problem: string | undefined
    if (prop.type === DIRECTIVE && prop.name === 'html') {
      problem = '`v-html` is not allowed'
    } else if (prop.type === ATTRIBUTE && FORBIDDEN.has(normalize(prop.name))) {
      problem = `the \`${prop.name}\` attribute is not allowed`
    } else if (
      prop.type === DIRECTIVE &&
      prop.name === 'bind' &&
      prop.arg?.type === SIMPLE_EXPRESSION &&
      FORBIDDEN.has(normalize(prop.arg.content))
    ) {
      problem = `binding \`${prop.arg.content}\` is not allowed`
    }
    if (problem !== undefined) {
      const error = new SyntaxError(
        `${problem}: it inserts raw HTML, an XSS risk. Render text with {{ }} instead (ADR 0011).`,
      ) as SyntaxError & { code: number; loc: typeof prop.loc }
      // A code outside Vue's own error range, so Vue never maps it to one of its messages.
      error.code = 1000
      error.loc = prop.loc
      context.onError(error)
    }
  }
}
