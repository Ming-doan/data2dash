/// <reference types="vite/client" />
import { shellEn } from '../app/i18n/en'
import { uiEn } from '../components/i18n/en'
import { authEn } from '../features/auth/i18n/en'
import { devUiEn } from '../features/dev-ui/i18n/en'
import { homeEn } from '../features/home/i18n/en'

const includeDevUi = typeof import.meta.env === 'undefined' ? true : import.meta.env.DEV

export const enDict = {
  ...shellEn,
  ...uiEn,
  ...authEn,
  ...homeEn,
  ...(includeDevUi ? devUiEn : ({} as typeof devUiEn)),
} as const
