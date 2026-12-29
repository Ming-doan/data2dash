import { translateApiError } from '../../api/errors'
import type { AppTranslator } from '../../i18n/types'
import type { ConnectorErrorDetail } from './api'
import { connectorText } from './connectorText'

export interface Failure {
  /** Which part failed. */
  part: string
  /** What the user can do. */
  fix: string
}

/** What failed in a connection test. The text of the database is never shown. */
export function connectorFailure(t: AppTranslator, detail: ConnectorErrorDetail): Failure {
  const failure = byCode(t, detail.code)
  const hint = connectorText(t, detail.hint_key)
  return hint ? { part: failure.part, fix: hint } : failure
}

function byCode(t: AppTranslator, code: ConnectorErrorDetail['code']): Failure {
  switch (code) {
    case 'dns_failed':
      return { part: t('sources.failure.name'), fix: t('sources.failure.nameFix') }
    case 'network_unreachable':
      return { part: t('sources.failure.port'), fix: t('sources.failure.portFix') }
    case 'tls_error':
      return { part: t('sources.failure.tls'), fix: t('sources.failure.tlsFix') }
    case 'authentication_failed':
      return { part: t('sources.failure.login'), fix: t('sources.failure.loginFix') }
    case 'database_not_found':
      return { part: t('sources.failure.database'), fix: t('sources.failure.databaseFix') }
    case 'permission_denied':
      return { part: t('sources.failure.rights'), fix: t('sources.failure.rightsFix') }
    case 'query_timeout':
    case 'cancelled':
      return { part: t('sources.failure.time'), fix: t('sources.failure.timeFix') }
    case 'invalid_config':
    case 'missing_secret':
      return { part: t('sources.failure.settings'), fix: t('sources.failure.settingsFix') }
    case 'corrupted_file':
      return { part: t('sources.failure.file'), fix: t('sources.failure.fileFix') }
    case 'path_not_allowed':
      return { part: t('sources.failure.path'), fix: t('sources.failure.pathFix') }
    case 'invalid_catalog':
      return { part: t('sources.failure.tables'), fix: t('errors.invalid_catalog') }
    case 'catalog_too_large':
      return { part: t('sources.failure.tables'), fix: t('errors.catalog_too_large') }
    default:
      return { part: t('sources.failure.other'), fix: t('sources.failure.otherFix') }
  }
}

/** What failed when the server or the runner could not do the request at all. */
export function requestFailure(t: AppTranslator, error: unknown): Failure {
  return { part: t('sources.failure.request'), fix: translateApiError(t, error) }
}
