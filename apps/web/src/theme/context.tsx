import {
  type Accessor,
  createContext,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  type ParentProps,
  useContext,
} from 'solid-js'
import {
  applyDocumentTheme,
  persistTheme,
  type ResolvedTheme,
  readStoredTheme,
  readSystemTheme,
  resolveTheme,
  type ThemePreference,
} from './storage'

export type { ResolvedTheme, ThemePreference }

export interface ThemeContextValue {
  theme: Accessor<ThemePreference>
  resolvedTheme: Accessor<ResolvedTheme>
  setTheme: (next: ThemePreference) => void
}

const ThemeContext = createContext<ThemeContextValue>()

export function ThemeProvider(props: ParentProps) {
  const [theme, setThemeSignal] = createSignal<ThemePreference>(readStoredTheme())
  const [systemTheme, setSystemTheme] = createSignal<ResolvedTheme>(readSystemTheme())
  const resolvedTheme = createMemo(() => resolveTheme(theme(), systemTheme()))

  const setTheme = (next: ThemePreference) => {
    setThemeSignal(next)
    persistTheme(next)
    applyDocumentTheme(resolveTheme(next, systemTheme()))
  }

  createEffect(
    () => resolvedTheme(),
    (resolved) => {
      applyDocumentTheme(resolved)
    },
  )

  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = (event: MediaQueryListEvent) => {
      setSystemTheme(event.matches ? 'dark' : 'light')
    }
    media.addEventListener('change', onChange)
    onCleanup(() => media.removeEventListener('change', onChange))
  }

  return <ThemeContext value={{ theme, resolvedTheme, setTheme }}>{props.children}</ThemeContext>
}

export function useOptionalTheme(): ThemeContextValue | undefined {
  return useContext(ThemeContext)
}

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext)
}
