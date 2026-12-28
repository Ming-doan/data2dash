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
import { type Account, clearPendingEmail, fetchMe, logoutSession } from './api'

export interface AuthContextValue {
  user: Accessor<Account | null>
  checked: Accessor<boolean>
  sessionExpired: Accessor<boolean>
  setAuthenticatedUser: (account: Account) => void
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

  let inFlight: Promise<Account | null> | null = null
  let previousWsState: WsConnectionState = 'disconnected'

  const refreshUser = async (): Promise<Account | null> => {
    if (inFlight) return inFlight
    inFlight = (async () => {
      try {
        const account = await fetchMe()
        setUser(account)
        setChecked(true)
        setSessionExpired(false)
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
    if (liveSocket.state() === 'reconnecting' || liveSocket.state() === 'connecting') {
      liveSocket.disconnect()
      liveSocket.connect()
    }
  }

  const clearSessionExpired = () => {
    setSessionExpired(false)
  }

  const logout = async () => {
    try {
      await logoutSession()
    } finally {
      clearPendingEmail()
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
