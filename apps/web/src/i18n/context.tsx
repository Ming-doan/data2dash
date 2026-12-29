import * as i18n from '@solid-primitives/i18n'
import {
  type Accessor,
  createContext,
  createEffect,
  createMemo,
  createSignal,
  type ParentProps,
  useContext,
} from 'solid-js'
import { enDict } from './en'
import type { AppTranslator, FlatTranslationDict, Locale } from './types'
import { viDict } from './vi'

export type { AppTranslator, Locale, TranslationKey } from './types'

const LOCALE_STORAGE_KEY = 'd2d.locale'

const dictionaries: Record<Locale, FlatTranslationDict> = {
  en: i18n.flatten(enDict) as unknown as FlatTranslationDict,
  vi: i18n.flatten(viDict) as unknown as FlatTranslationDict,
}

/** The language chosen in this browser, if one was. */
export function readStoredLocale(): Locale | null {
  if (typeof window === 'undefined') return null
  try {
    const stored = window.localStorage.getItem(LOCALE_STORAGE_KEY)
    if (stored === 'en' || stored === 'vi') {
      return stored
    }
  } catch {
    // Ignore storage errors when access is restricted.
  }
  return null
}

function readInitialLocale(): Locale {
  const stored = readStoredLocale()
  if (stored) return stored
  if (typeof navigator !== 'undefined' && navigator.language.toLowerCase().startsWith('vi')) {
    return 'vi'
  }
  return 'en'
}

function persistLocale(locale: Locale): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale)
  } catch {
    // Ignore storage errors when access is restricted.
  }
}

function applyDocumentLocale(locale: Locale): void {
  if (typeof document === 'undefined') return
  document.documentElement.lang = locale
}

export interface I18nContextValue {
  locale: Accessor<Locale>
  setLocale: (next: Locale) => void
  t: AppTranslator
}

const I18nContext = createContext<I18nContextValue>()

export function I18nProvider(props: ParentProps) {
  const initialLocale = readInitialLocale()
  applyDocumentLocale(initialLocale)

  const [locale, setLocaleSignal] = createSignal<Locale>(initialLocale)
  const dict = createMemo(() => dictionaries[locale()])
  const t = i18n.translator(dict, i18n.resolveTemplate, i18n.missingKeyAsPath)

  const setLocale = (next: Locale) => {
    setLocaleSignal(next)
    persistLocale(next)
    applyDocumentLocale(next)
  }

  createEffect(
    () => locale(),
    (next) => {
      applyDocumentLocale(next)
    },
  )

  return <I18nContext value={{ locale, setLocale, t }}>{props.children}</I18nContext>
}

export function useOptionalI18n(): I18nContextValue | undefined {
  return useContext(I18nContext)
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext)
}
