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
import { readStoredLocale, useOptionalI18n } from '../../i18n/context'
import { useOptionalTheme } from '../../theme/context'
import { readStoredThemeChoice } from '../../theme/storage'
import {
  type Account,
  clearPendingEmail,
  clearPendingInviteToken,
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
  /** Saves a choice of the logged-in person to the account. */
  savePreferences: (patch: UpdateAccountInput) => Promise<void>
  clearAccountAfterDelete: () => void
  clearSessionExpired: () => void
  ensureLoaded: () => Promise<Account | null>
  refreshUser: () => Promise<Account | null>
  logout: () => Promise<void>
}

const AuthContext = createContext<AuthContextValue | null>(null)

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
  // Kept beside `user`, which shows a new value only after the next flush.
  let accountId: string | null = null
  let lastSave: Promise<unknown> = Promise.resolve()

  const dropAccount = () => {
    accountId = null
    setUser(null)
  }

  const showAccount = (account: Account) => {
    accountId = account.id
    setUser(account)
    if (account.language) i18n?.setLocale(account.language)
    if (account.theme) themeCtx?.setTheme(account.theme)
  }

  // One at a time, so that the server applies the choices in the order they were made.
  const savePreferences = (patch: UpdateAccountInput): Promise<void> => {
    const seq = ++prefSeq
    const owner = accountId
    const save = lastSave.then(async () => {
      // A choice must not reach the account of whoever logged in while it waited.
      if (accountId !== owner) return
      const updated = await updateAccountSettings(patch)
      // A later save, a logout or another login makes this answer old.
      if (seq === prefSeq && accountId === updated.id) showAccount(updated)
    })
    lastSave = save.catch(() => {})
    return save
  }

  /**
   * The one rule for every way into a session: what the account has saved wins. What it has not
   * saved yet is taken from the choice made in this browser, and saved to the account.
   */
  const adoptAccount = (account: Account) => {
    showAccount(account)
    // Another browser may have saved a choice since the account was read.
    const chosen: UpdateAccountInput = { only_if_unset: true }
    const locale = account.language ? null : readStoredLocale()
    const theme = account.theme ? null : readStoredThemeChoice()
    if (locale) chosen.language = locale
    if (theme) chosen.theme = theme
    if (locale || theme) {
      // Nobody asked for this save, and the next page load tries it again.
      void savePreferences(chosen).catch(() => {})
    }
  }

  const refreshUser = async (): Promise<Account | null> => {
    if (inFlight) return inFlight
    inFlight = (async () => {
      try {
        const account = await fetchMe()
        adoptAccount(account)
        setChecked(true)
        setSessionExpired(false)
        return account
      } catch (err) {
        if (err instanceof ApiRequestError && err.status === 401) {
          if (user() !== null) {
            setSessionExpired(true)
          }
          dropAccount()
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
    adoptAccount(account)
    setChecked(true)
    setSessionExpired(false)
    if (liveSocket.state() === 'reconnecting' || liveSocket.state() === 'connecting') {
      liveSocket.disconnect()
      liveSocket.connect()
    }
  }

  const clearAccountAfterDelete = () => {
    clearPendingEmail()
    clearPendingInviteToken()
    dropAccount()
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
      clearPendingInviteToken()
      dropAccount()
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
        savePreferences,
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
