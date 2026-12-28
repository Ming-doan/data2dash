import {
  type Accessor,
  createContext,
  createEffect,
  createSignal,
  type ParentProps,
  useContext,
} from 'solid-js'
import { ApiRequestError } from '../../api/errors'
import type { WsConnectionState } from '../../api/ws'
import { useLiveSocket } from '../../api/wsContext'
import { useOptionalI18n } from '../../i18n/context'
import { useOptionalTheme } from '../../theme/context'
import {
  type Account,
  clearPendingEmail,
  fetchMe,
  logoutSession,
  type UpdateAccountInput,
  updateAccountSettings,
} from './api'

export interface AuthContextValue {
  user: Accessor<Account | null>
  checked: Accessor<boolean>
  sessionExpired: Accessor<boolean>
  setAuthenticatedUser: (account: Account) => void
  updatePreferences: (patch: UpdateAccountInput) => Promise<Account | null>
  clearAccountAfterDelete: () => void
  clearSessionExpired: () => void
  ensureLoaded: () => Promise<Account | null>
  refreshUser: () => Promise<Account | null>
  logout: () => Promise<void>
}

const AuthContext = createContext<AuthContextValue | null>(null)

const SYNCED_PREFS_KEY = 'd2d.auth.syncedPrefs'

interface SyncedPrefs {
  userId: string
  language: string
  theme: string
}

function readSyncedPrefs(): SyncedPrefs | null {
  if (typeof window === 'undefined') return null
  try {
    const raw = window.localStorage.getItem(SYNCED_PREFS_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<SyncedPrefs>
    if (
      typeof parsed.userId === 'string' &&
      typeof parsed.language === 'string' &&
      typeof parsed.theme === 'string'
    ) {
      return parsed as SyncedPrefs
    }
    return null
  } catch {
    return null
  }
}

function writeSyncedPrefs(prefs: SyncedPrefs): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(SYNCED_PREFS_KEY, JSON.stringify(prefs))
  } catch {
    // Ignore storage errors.
  }
}

function clearSyncedPrefs(): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.removeItem(SYNCED_PREFS_KEY)
  } catch {
    // Ignore storage errors.
  }
}

function hasStoredPreference(key: string): boolean {
  if (typeof window === 'undefined') return false
  try {
    return window.localStorage.getItem(key) !== null
  } catch {
    return false
  }
}

export function AuthProvider(props: ParentProps) {
  const [user, setUser] = createSignal<Account | null>(null)
  const [checked, setChecked] = createSignal(false)
  const [sessionExpired, setSessionExpired] = createSignal(false)
  const liveSocket = useLiveSocket()
  const i18n = useOptionalI18n()
  const themeCtx = useOptionalTheme()

  let inFlight: Promise<Account | null> | null = null
  let previousWsState: WsConnectionState = 'disconnected'
  let prefSeq = 0

  const recordSynced = (account: Account) => {
    if (
      (account.language === 'en' || account.language === 'vi') &&
      (account.theme === 'system' || account.theme === 'light' || account.theme === 'dark')
    ) {
      writeSyncedPrefs({
        userId: account.id,
        language: account.language,
        theme: account.theme,
      })
    }
  }

  const syncPreferences = (account: Account) => {
    if (account.language === 'en' || account.language === 'vi') {
      i18n?.setLocale(account.language)
    }
    if (account.theme === 'system' || account.theme === 'light' || account.theme === 'dark') {
      themeCtx?.setTheme(account.theme)
    }
    recordSynced(account)
  }

  const syncPreferencesOnLoad = (account: Account) => {
    const prev = readSyncedPrefs()
    const sameUser = prev?.userId === account.id

    if (account.language === 'en' || account.language === 'vi') {
      const serverChanged = sameUser && prev.language !== account.language
      if (!hasStoredPreference('d2d.locale') || serverChanged) {
        i18n?.setLocale(account.language)
      }
    }
    if (account.theme === 'system' || account.theme === 'light' || account.theme === 'dark') {
      const serverChanged = sameUser && prev.theme !== account.theme
      if (!hasStoredPreference('d2d.theme') || serverChanged) {
        themeCtx?.setTheme(account.theme)
      }
    }
    recordSynced(account)
  }

  const refreshUser = async (): Promise<Account | null> => {
    if (inFlight) return inFlight
    inFlight = (async () => {
      try {
        const account = await fetchMe()
        setUser(account)
        setChecked(true)
        setSessionExpired(false)
        syncPreferencesOnLoad(account)
        return account
      } catch (err) {
        if (err instanceof ApiRequestError && err.status === 401) {
          if (user() !== null) {
            setSessionExpired(true)
          }
          setUser(null)
          setChecked(true)
          return null
        }
        return user()
      } finally {
        inFlight = null
      }
    })()
    return inFlight
  }

  const ensureLoaded = async (): Promise<Account | null> => {
    if (checked()) return user()
    return refreshUser()
  }

  const setAuthenticatedUser = (account: Account) => {
    setUser(account)
    setChecked(true)
    setSessionExpired(false)
    syncPreferences(account)
    if (liveSocket.state() === 'reconnecting' || liveSocket.state() === 'connecting') {
      liveSocket.disconnect()
      liveSocket.connect()
    }
  }

  const updatePreferences = async (patch: UpdateAccountInput): Promise<Account | null> => {
    const current = user()
    if (!current) return null
    const seq = ++prefSeq
    try {
      const updated = await updateAccountSettings(patch)
      if (seq === prefSeq && user() !== null) {
        setUser(updated)
        syncPreferences(updated)
      }
      return updated
    } catch {
      return current
    }
  }

  const clearAccountAfterDelete = () => {
    clearPendingEmail()
    clearSyncedPrefs()
    setUser(null)
    setChecked(true)
    setSessionExpired(false)
    liveSocket.disconnect()
  }

  const clearSessionExpired = () => {
    setSessionExpired(false)
  }

  const logout = async () => {
    try {
      await logoutSession()
    } finally {
      clearPendingEmail()
      clearSyncedPrefs()
      setUser(null)
      setChecked(true)
      setSessionExpired(false)
    }
  }

  // When the authenticated live socket drops, verify whether the session ended on the server.
  createEffect(
    () => ({ ws: liveSocket.state(), currentUser: user() }),
    ({ ws, currentUser }) => {
      const wasConnected = previousWsState === 'connected'
      previousWsState = ws
      if (wasConnected && ws !== 'connected' && currentUser !== null) {
        void refreshUser()
      }
    },
  )

  return (
    <AuthContext
      value={{
        user,
        checked,
        sessionExpired,
        setAuthenticatedUser,
        updatePreferences,
        clearAccountAfterDelete,
        clearSessionExpired,
        ensureLoaded,
        refreshUser,
        logout,
      }}
    >
      {props.children}
    </AuthContext>
  )
}

export function useOptionalAuth(): AuthContextValue | null {
  return useContext(AuthContext)
}

export function useAuth(): AuthContextValue {
  const ctx = useContext(AuthContext)
  if (!ctx) {
    throw new Error('useAuth must be used inside AuthProvider')
  }
  return ctx
}
