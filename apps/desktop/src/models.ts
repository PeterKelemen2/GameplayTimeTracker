// The shapes the UI reads, named once. Commands return the `_Serialize` variants of the generated types.
export type {
  GameDetail_Serialize as GameDetail,
  GameSummary_Serialize as GameSummary,
  LaunchConfig_Serialize as LaunchConfig,
  LaunchKind,
  Matcher,
  MatcherKind,
  NoFolderReason,
  Session_Serialize as Session,
  Value,
} from './bindings'

// Stats (ADR 0022).
export type { DailyStats, DayPlaytime, GameTotals, StatsTotals } from './bindings'
