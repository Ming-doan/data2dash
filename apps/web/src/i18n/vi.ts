/// <reference types="vite/client" />
import { shellVi } from '../app/i18n/vi'
import { uiVi } from '../components/i18n/vi'
import { authVi } from '../features/auth/i18n/vi'
import { chartsVi } from '../features/charts/i18n/vi'
import { chatVi } from '../features/chat/i18n/vi'
import { devUiVi } from '../features/dev-ui/i18n/vi'
import { projectsVi } from '../features/projects/i18n/vi'
import { runnersVi } from '../features/runners/i18n/vi'
import { settingsVi } from '../features/settings/i18n/vi'
import { exploreVi } from '../features/sources/explore/i18n/vi'
import { sourcesVi } from '../features/sources/i18n/vi'
import type { enDict } from './en'
import type { MatchDictionary } from './types'

const includeDevUi = typeof import.meta.env === 'undefined' ? true : import.meta.env.DEV

export const viDict: MatchDictionary<typeof enDict> = {
  ...shellVi,
  ...uiVi,
  ...authVi,
  ...chartsVi,
  ...chatVi,
  ...projectsVi,
  ...runnersVi,
  ...settingsVi,
  ...sourcesVi,
  ...exploreVi,
  ...(includeDevUi ? devUiVi : ({} as typeof devUiVi)),
}
