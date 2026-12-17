// One function per API call the UI makes, typed with the generated bindings.
import type {
  AdminUser,
  ChangePasswordRequest,
  CreateInviteRequest,
  CreatedInvite,
  CreateUserRequest,
  InviteInfo,
  LoginRequest,
  PasswordResetRequest,
  RegisterRequest,
  RegistrationSettings,
  RoleInfo,
  ServerInfo,
  SessionInfo,
  SetRolesRequest,
  SetupRequest,
  UpdateMeRequest,
  UpdateUserRequest,
  User,
} from './bindings'
import { createApiClient } from './client'

/** The client of the app. `app.ts` sets its handlers. */
export const api = createApiClient()

const API = '/api/v1'
const id = encodeURIComponent

export const getServerInfo = () => api.get<ServerInfo>(`${API}/server-info`)

export const setup = (body: SetupRequest) => api.post<User>(`${API}/setup`, body)
export const login = (body: LoginRequest) => api.post<User>(`${API}/auth/login`, body)
export const register = (body: RegisterRequest) => api.post<User>(`${API}/auth/register`, body)
export const logout = () => api.post(`${API}/auth/logout`)

/** A 401 is no error here: the session store reads it as "logged out", so no handler runs. */
export const getMe = () => api.get<User>(`${API}/me`, { handleAuth: false })
export const updateMe = (body: UpdateMeRequest) => api.patch<User>(`${API}/me`, body)
export const changePassword = (body: ChangePasswordRequest) => api.post(`${API}/me/password`, body)
export const listSessions = () => api.get<SessionInfo[]>(`${API}/me/sessions`)
export const revokeSession = (sessionId: string) =>
  api.delete(`${API}/me/sessions/${id(sessionId)}`)

export const listUsers = () => api.get<AdminUser[]>(`${API}/admin/users`)
export const createUser = (body: CreateUserRequest) =>
  api.post<AdminUser>(`${API}/admin/users`, body)
export const updateUser = (userId: string, body: UpdateUserRequest) =>
  api.patch<AdminUser>(`${API}/admin/users/${id(userId)}`, body)
export const setRoles = (userId: string, body: SetRolesRequest) =>
  api.put<AdminUser>(`${API}/admin/users/${id(userId)}/roles`, body)
export const resetPassword = (userId: string, body: PasswordResetRequest) =>
  api.post(`${API}/admin/users/${id(userId)}/password-reset`, body)
export const listRoles = () => api.get<RoleInfo[]>(`${API}/admin/roles`)

export const listInvites = () => api.get<InviteInfo[]>(`${API}/admin/invites`)
export const createInvite = (body: CreateInviteRequest) =>
  api.post<CreatedInvite>(`${API}/admin/invites`, body)
export const revokeInvite = (inviteId: string) => api.delete(`${API}/admin/invites/${id(inviteId)}`)

export const getRegistration = () =>
  api.get<RegistrationSettings>(`${API}/admin/settings/registration`)
export const setRegistration = (body: RegistrationSettings) =>
  api.put<RegistrationSettings>(`${API}/admin/settings/registration`, body)
