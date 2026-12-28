import type { Translator } from '@solid-primitives/i18n'
import type { enDict } from './en'

export type Locale = 'en' | 'vi'

export type MatchDictionary<T> = {
  readonly [K in keyof T]: T[K] extends string ? string : MatchDictionary<T[K]>
}

export type LeafKeys<T> = {
  [K in keyof T & string]: T[K] extends string ? K : `${K}.${LeafKeys<T[K]>}`
}[keyof T & string]

export type TranslationKey = LeafKeys<typeof enDict>

export type FlatTranslationDict = {
  readonly [K in TranslationKey]: string
}

export type AppTranslator = Translator<FlatTranslationDict, string>
