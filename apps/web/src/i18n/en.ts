/// <reference types="vite/client" />
import { shellEn } from '../app/i18n/en'
import { uiEn } from '../components/i18n/en'
import { authEn } from '../features/auth/i18n/en'
import { chartsEn } from '../features/charts/i18n/en'
import { chatEn } from '../features/chat/i18n/en'
import { devUiEn } from '../features/dev-ui/i18n/en'
import { projectsEn } from '../features/projects/i18n/en'
import { runnersEn } from '../features/runners/i18n/en'
import { settingsEn } from '../features/settings/i18n/en'
import { exploreEn } from '../features/sources/explore/i18n/en'
import { sourcesEn } from '../features/sources/i18n/en'

const includeDevUi = typeof import.meta.env === 'undefined' ? true : import.meta.env.DEV

export const enDict = {
  ...shellEn,
  ...uiEn,
  ...authEn,
  ...chartsEn,
  ...chatEn,
  ...projectsEn,
  ...runnersEn,
  ...settingsEn,
  ...sourcesEn,
  ...exploreEn,
  ...(includeDevUi ? devUiEn : ({} as typeof devUiEn)),
} as const
