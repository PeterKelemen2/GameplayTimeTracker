import type { CloudStatus_Serialize, UserGame_Serialize } from '../bindings'

export const cloudStatus = (
  overrides: Partial<CloudStatus_Serialize> = {},
): CloudStatus_Serialize => ({
  server_url: 'https://gtt.example.com',
  display_name: 'Ada',
  status: 'active',
  session_sync: 'on',
  plain_http: false,
  token_storage: 'keyring',
  pending_changes: 0,
  last_connected_at: 1_700_000_000_000,
  last_synced_at: null,
  backfill_choice: 'all',
  paused_reason: null,
  last_error: null,
  ...overrides,
})

export const userGame = (overrides: Partial<UserGame_Serialize> = {}): UserGame_Serialize => ({
  id: 'u1',
  display_name: 'Hades',
  game_id: 'c1',
  sgdb_id: 5254,
  verified: true,
  created_at: '2026-01-01T00:00:00Z',
  ...overrides,
})
