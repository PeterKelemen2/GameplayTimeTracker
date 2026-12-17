import type { AdminUser, InviteInfo, ServerInfo, SessionInfo, User } from '../api/bindings'

export const serverInfo = (over: Partial<ServerInfo> = {}): ServerInfo => ({
  version: '3.0.0',
  min_desktop_version: '3.0.0',
  registration_mode: 'closed',
  tls: true,
  sgdb_proxy: false,
  setup_required: false,
  ...over,
})

export const user = (over: Partial<User> = {}): User => ({
  id: '11111111-1111-4111-8111-111111111111',
  email: 'ada@example.com',
  username: 'ada',
  display_name: null,
  roles: ['user'],
  permissions: [],
  must_change_password: false,
  created_at: '2026-12-01T10:00:00Z',
  ...over,
})

export const admin = (over: Partial<User> = {}): User =>
  user({
    id: '22222222-2222-4222-8222-222222222222',
    email: 'root@example.com',
    username: 'root',
    roles: ['admin'],
    permissions: ['server.settings', 'users.manage'],
    ...over,
  })

export const adminUser = (over: Partial<AdminUser> = {}): AdminUser => ({
  id: '33333333-3333-4333-8333-333333333333',
  email: 'bob@example.com',
  username: 'bob',
  display_name: null,
  roles: ['user'],
  is_active: true,
  must_change_password: false,
  created_at: '2026-12-02T10:00:00Z',
  ...over,
})

export const roles = [
  { name: 'admin', description: null, permissions: ['server.settings', 'users.manage'] },
  { name: 'user', description: null, permissions: [] },
]

export const invite = (over: Partial<InviteInfo> = {}): InviteInfo => ({
  id: '44444444-4444-4444-8444-444444444444',
  role: 'user',
  status: 'active',
  created_by: { id: '22222222-2222-4222-8222-222222222222', username: 'root' },
  created_at: '2026-12-03T10:00:00Z',
  expires_at: '2026-12-10T10:00:00Z',
  used_at: null,
  used_by: null,
  ...over,
})

export const session = (over: Partial<SessionInfo> = {}): SessionInfo => ({
  id: '55555555-5555-4555-8555-555555555555',
  current: false,
  created_at: '2026-12-04T10:00:00Z',
  last_used_at: null,
  last_ip: null,
  user_agent: 'Firefox on Linux',
  expires_at: '2027-01-03T10:00:00Z',
  ...over,
})
