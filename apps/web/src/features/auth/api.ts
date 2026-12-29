import { apiClient } from '../../api/client'
import { ApiRequestError, isApiErrorBody } from '../../api/errors'
import type { components } from '../../api/schema.d'
import type { Locale } from '../../i18n/types'

export type Account = components['schemas']['Account']
export type UpdateAccountInput = components['schemas']['UpdateAccount']
export type DeleteAccountInput = components['schemas']['DeleteAccount']
export type OAuthProvider = components['schemas']['Provider']
export type LoginMethods = components['schemas']['LoginMethods']
export type SessionInfo = components['schemas']['Session']

const PENDING_EMAIL_KEY = 'd2d.auth.pendingEmail'
const PENDING_INVITE_KEY = 'd2d.auth.pendingInviteToken'
const INVITE_TTL_MS = 7 * 24 * 60 * 60 * 1000

export type SharedProjectSummary = components['schemas']['SharedProjectSummary']
export type DeletionPreview = components['schemas']['DeletionPreview']

export interface PendingEmailState {
  email: string
  mode: 'register' | 'reset'
}

function toApiError(status: number, error: unknown): ApiRequestError {
  if (isApiErrorBody(error)) {
    return new ApiRequestError(status, error)
  }
  return new ApiRequestError(status, {
    code: 'unknown',
    message_key: 'errors.unknown',
    details: error ?? null,
  })
}

export async function fetchMe(signal?: AbortSignal): Promise<Account> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/auth/me',
    signal ? { signal } : undefined,
  )
  if (data) return data
  throw toApiError(response.status, error)
}

export async function fetchProviders(signal?: AbortSignal): Promise<OAuthProvider[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/auth/providers',
    signal ? { signal } : undefined,
  )
  if (data) return data.providers
  throw toApiError(response.status, error)
}

export async function loginWithPassword(email: string, password: string): Promise<Account> {
  const { data, error, response } = await apiClient.POST('/api/v1/auth/login', {
    body: { email, password },
  })
  if (data) return data
  throw toApiError(response.status, error)
}

export async function logoutSession(): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/logout')
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function registerEmail(email: string, locale: Locale): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/register', {
    body: { email },
    headers: { 'Accept-Language': locale },
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function resendConfirmation(email: string, locale: Locale): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/resend', {
    body: { email },
    headers: { 'Accept-Language': locale },
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function verifyEmail(token: string, password: string): Promise<Account> {
  const { data, error, response } = await apiClient.POST('/api/v1/auth/verify', {
    body: { token, password },
  })
  if (data) return data
  throw toApiError(response.status, error)
}

export async function forgotPassword(email: string, locale: Locale): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/forgot-password', {
    body: { email },
    headers: { 'Accept-Language': locale },
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function resetPassword(token: string, password: string): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/reset-password', {
    body: { token, password },
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function startOAuthLogin(provider: OAuthProvider, next: string): Promise<string> {
  const { data, error, response } = await apiClient.POST('/api/v1/auth/oauth/{provider}/start', {
    params: { path: { provider } },
    body: { next },
  })
  if (data) return data.url
  throw toApiError(response.status, error)
}

export async function updateAccountSettings(body: UpdateAccountInput): Promise<Account> {
  const { data, error, response } = await apiClient.PATCH('/api/v1/auth/me', { body })
  if (data) return data
  throw toApiError(response.status, error)
}

export async function fetchDeletionPreview(): Promise<components['schemas']['DeletionPreview']> {
  const { data, error, response } = await apiClient.GET('/api/v1/auth/account')
  if (data) return data
  throw toApiError(response.status, error)
}

export async function deleteAccount(body: DeleteAccountInput): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/auth/account', { body })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function fetchIdentities(signal?: AbortSignal): Promise<LoginMethods> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/auth/identities',
    signal ? { signal } : undefined,
  )
  if (data) return data
  throw toApiError(response.status, error)
}

export async function startOAuthLink(
  provider: OAuthProvider,
  body: { password?: string | null; next?: string | null },
): Promise<string> {
  const { data, error, response } = await apiClient.POST(
    '/api/v1/auth/identities/{provider}/link',
    {
      params: { path: { provider } },
      body,
    },
  )
  if (data) return data.url
  throw toApiError(response.status, error)
}

export async function unlinkOAuthProvider(
  provider: OAuthProvider,
  body: { password?: string | null },
): Promise<void> {
  const { error, response } = await apiClient.POST('/api/v1/auth/identities/{provider}/unlink', {
    params: { path: { provider } },
    body,
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function fetchSessions(signal?: AbortSignal): Promise<SessionInfo[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/auth/sessions',
    signal ? { signal } : undefined,
  )
  if (data) return data
  throw toApiError(response.status, error)
}

export async function revokeSession(id: string): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/auth/sessions/{id}', {
    params: { path: { id } },
  })
  if (response.ok) return
  throw toApiError(response.status, error)
}

export async function revokeOtherSessions(): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/auth/sessions')
  if (response.ok) return
  throw toApiError(response.status, error)
}

export function savePendingEmail(state: PendingEmailState): void {
  if (typeof window === 'undefined') return
  try {
    window.sessionStorage.setItem(PENDING_EMAIL_KEY, JSON.stringify(state))
  } catch {
    // Ignore storage errors when sessionStorage is restricted.
  }
}

export function readPendingEmail(): PendingEmailState | null {
  if (typeof window === 'undefined') return null
  try {
    const raw = window.sessionStorage.getItem(PENDING_EMAIL_KEY)
    if (!raw) return null
    const parsed: unknown = JSON.parse(raw)
    if (
      typeof parsed === 'object' &&
      parsed !== null &&
      typeof (parsed as PendingEmailState).email === 'string' &&
      ((parsed as PendingEmailState).mode === 'register' ||
        (parsed as PendingEmailState).mode === 'reset')
    ) {
      return parsed as PendingEmailState
    }
    return null
  } catch {
    return null
  }
}

export function clearPendingEmail(): void {
  if (typeof window === 'undefined') return
  try {
    window.sessionStorage.removeItem(PENDING_EMAIL_KEY)
  } catch {
    // Ignore storage errors when sessionStorage is restricted.
  }
}

interface StoredInviteToken {
  token: string
  savedAt: number
}

export function savePendingInviteToken(token: string): void {
  if (typeof window === 'undefined') return
  const trimmed = token.trim()
  if (!trimmed) return
  const payload = JSON.stringify({
    token: trimmed,
    savedAt: Date.now(),
  } satisfies StoredInviteToken)
  for (const storage of [window.sessionStorage, window.localStorage]) {
    try {
      storage.setItem(PENDING_INVITE_KEY, payload)
    } catch {
      // Ignore storage errors when access is restricted.
    }
  }
}

export function readPendingInviteToken(): string | null {
  if (typeof window === 'undefined') return null
  for (const storage of [window.sessionStorage, window.localStorage]) {
    try {
      const raw = storage.getItem(PENDING_INVITE_KEY)
      if (!raw) continue
      const parsed = JSON.parse(raw) as Partial<StoredInviteToken>
      if (
        typeof parsed.token === 'string' &&
        parsed.token.length > 0 &&
        typeof parsed.savedAt === 'number' &&
        Date.now() - parsed.savedAt < INVITE_TTL_MS
      ) {
        return parsed.token
      }
      storage.removeItem(PENDING_INVITE_KEY)
    } catch {
      // Ignore malformed or restricted storage.
    }
  }
  return null
}

export function clearPendingInviteToken(): void {
  if (typeof window === 'undefined') return
  for (const storage of [window.sessionStorage, window.localStorage]) {
    try {
      storage.removeItem(PENDING_INVITE_KEY)
    } catch {
      // Ignore storage errors when access is restricted.
    }
  }
}
