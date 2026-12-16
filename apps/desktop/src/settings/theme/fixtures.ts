// Themes as the core returns them, for the tests of the Appearance section.
import { DARK_THEME, LIGHT_THEME } from '@gtt/ui/theme'
import type {
  ThemeProfile_Serialize as ThemeProfile,
  ThemeSummary_Serialize as ThemeSummary,
} from '../../bindings'
import { DARK_ID, LIGHT_ID } from '../../test/core'

export const CUSTOM_ID = 'a1b2c3d4-0000-4000-8000-000000000001'
export const OTHER_ID = 'a1b2c3d4-0000-4000-8000-000000000002'

export const darkSummary: ThemeSummary = {
  id: DARK_ID,
  name: 'Dark',
  is_builtin: true,
  color_scheme: 'dark',
  created_at: 1_700_000_000_000,
  updated_at: null,
}

export const lightSummary: ThemeSummary = {
  id: LIGHT_ID,
  name: 'Light',
  is_builtin: true,
  color_scheme: 'light',
  created_at: 1_700_000_000_000,
  updated_at: null,
}

export function customSummary(overrides: Partial<ThemeSummary> = {}): ThemeSummary {
  return {
    id: CUSTOM_ID,
    name: 'Night',
    is_builtin: false,
    color_scheme: 'dark',
    created_at: 1_700_000_001_000,
    updated_at: null,
    ...overrides,
  }
}

/** Built-in themes first, then the custom ones, as `themes_list` orders them. */
export function themeList(...custom: ThemeSummary[]): ThemeSummary[] {
  return [darkSummary, lightSummary, ...custom]
}

export function profileOf(summary: ThemeSummary, scheme: 'dark' | 'light' = 'dark'): ThemeProfile {
  return {
    ...summary,
    document: structuredClone(scheme === 'dark' ? DARK_THEME : LIGHT_THEME) as unknown,
  } as ThemeProfile
}
