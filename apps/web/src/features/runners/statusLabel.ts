import type { AppTranslator } from '../../i18n/types'
import type { RunnerStatus } from './api'

export function statusLabel(t: AppTranslator, status: RunnerStatus): string {
  switch (status) {
    case 'not_paired':
      return t('runners.status.notPaired')
    case 'online':
      return t('runners.status.online')
    case 'offline':
      return t('runners.status.offline')
    case 'update_needed':
      return t('runners.status.updateNeeded')
  }
}
