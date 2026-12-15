# 0011: The Vue compiler checks templates for raw HTML, not oxlint

**Status:** Accepted (2026-12-15)

## Context

[frontend.md § Security rules](../architecture/frontend.md#security-rules) required oxlint's `vue/no-v-html` rule as an
error. A test with oxlint 1.98.0 showed that this rule cannot run:

- oxlint's own `vue` plugin checks only the `<script>` blocks of `.vue` files. It has no template rules, and
  `vue/no-v-html` does not exist in it.
- oxlint can load ESLint plugins through `jsPlugins`. The `eslint-plugin-vue` rule loads, but it fails on every file
  with "Use the latest vue-eslint-parser". Template rules need that parser, and oxlint cannot use a custom parser.

The rule exists to stop XSS through `v-html`. An XSS in the desktop webview equals code execution on the user's PC
([desktop.md § Webview hardening](../architecture/desktop.md#webview-hardening)), so the check cannot be dropped.

## Decision

- A Vue compiler node transform, `noRawHtml`, in `@gtt/ui` rejects raw HTML in templates. It fails on:
  - the `v-html` directive
  - a static or bound `innerHTML` or `outerHTML` attribute (`:innerHTML`, `:inner-html`, `v-bind:outerHTML`, …),
    which `vue/no-v-html` does not catch
- Both apps register the transform in their Vite config, so `vite build` fails on a violation.
- A script, `pnpm lint:templates`, compiles every `.vue` file in the repository with the same transform. It also
  rejects `innerHTML`, `outerHTML`, `insertAdjacentHTML` and `document.write` in scripts. `pnpm lint` runs it after
  oxlint, so CI fails on a violation.
- oxlint and oxfmt stay the linter and the formatter for everything else. ESLint is not added.

## Consequences

- The check runs in the build itself, so a skipped lint step cannot let `v-html` through.
- Editors show no inline warning for `v-html`. The error appears when Vite compiles the component, in the dev server
  too.
- If oxlint gains template rules later, `vue/no-v-html` can replace the script part of the check. The compiler
  transform should stay, because it also catches `innerHTML` bindings.
