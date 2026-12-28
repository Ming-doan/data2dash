import { shellVi } from '../app/i18n/vi'
import { homeVi } from '../features/home/i18n/vi'
import type { enDict } from './en'
import type { MatchDictionary } from './types'

export const viDict: MatchDictionary<typeof enDict> = {
  ...shellVi,
  ...homeVi,
}
