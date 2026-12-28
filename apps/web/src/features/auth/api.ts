import { apiClient } from '../../api/client'
import { ApiRequestError, isApiErrorBody } from '../../api/errors'
import type { components } from '../../api/schema.d'
import type { Locale } from '../../i18n/types'

export type Account = components['schemas']['Account']
export type OAuthProvider = components['schemas']['Provider']

const PENDING_EMAIL_KEY = 'd2d.auth.pendingEmail'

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
