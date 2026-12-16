// `@gtt/ui/theme`: the theme engine (frontend.md § Theming). The global rules that use the tokens live in
// `./base.css`.

export {
  DERIVED_TOKENS,
  MAX_THEME_BYTES,
  THEME_VERSION,
  TOKEN_GROUPS,
  TOKENS,
  type BooleanToken,
  type ColorToken,
  type DerivedToken,
  type NumberToken,
  type PxToken,
  type TokenGroup,
  type TokenKind,
  type TokenSpec,
} from './tokens.ts'
export {
  BUILTIN_THEMES,
  colorSchemeOf,
  DARK_THEME,
  DEFAULT_THEME,
  LIGHT_THEME,
  parseTheme,
  parseThemeJson,
  validateTokenValue,
  type Theme,
  type ThemeIssue,
  type ThemeIssueCode,
  type ThemeParseResult,
  type ThemeSection,
  type TokenPath,
} from './parse.ts'
export {
  applyTheme,
  clearTheme,
  REDUCED_MOTION_QUERY,
  THEME_CSS_VARS,
  themeToCssVars,
  type ApplyThemeOptions,
  type CssVarEntry,
  type ThemeCssOptions,
} from './css.ts'
export {
  colorSchemeOfBackground,
  formatHexColor,
  isHexColor,
  LIGHT_LUMINANCE_THRESHOLD,
  parseHexColor,
  relativeLuminance,
  type ColorScheme,
  type Rgba,
} from './color.ts'
export {
  checkContrast,
  CONTRAST_PAIRS,
  contrastRatio,
  type ContrastPair,
  type ContrastResult,
} from './contrast.ts'
