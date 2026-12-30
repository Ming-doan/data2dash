import type { AppTranslator } from '../i18n/types'
import type { components } from './schema.d'

export type ApiErrorBody = components['schemas']['ErrorBody']

export class ApiRequestError extends Error {
  readonly status: number
  readonly code: string
  readonly messageKey: string
  readonly details: unknown

  constructor(status: number, body: ApiErrorBody) {
    super(body.message_key)
    this.name = 'ApiRequestError'
    this.status = status
    this.code = body.code
    this.messageKey = body.message_key
    this.details = body.details
  }
}

export function isApiErrorBody(value: unknown): value is ApiErrorBody {
  if (typeof value !== 'object' || value === null) return false
  const record = value as Record<string, unknown>
  return typeof record.code === 'string' && typeof record.message_key === 'string'
}

export function translateApiError(t: AppTranslator, error: unknown): string {
  const code =
    error instanceof ApiRequestError
      ? error.code
      : isApiErrorBody(error)
        ? error.code
        : error instanceof TypeError
          ? 'network_error'
          : 'unknown'

  switch (code) {
    case 'not_found':
      return t('errors.not_found')
    case 'method_not_allowed':
      return t('errors.method_not_allowed')
    case 'payload_too_large':
      return t('errors.payload_too_large')
    case 'invalid_request':
      return t('errors.invalid_request')
    case 'internal_error':
      return t('errors.internal_error')
    case 'origin_not_allowed':
      return t('errors.origin_not_allowed')
    case 'too_many_connections':
      return t('errors.too_many_connections')
    case 'rate_limited':
      return t('errors.rate_limited')
    case 'database_unavailable':
      return t('errors.database_unavailable')
    case 'runner_offline':
      return t('errors.runner_offline')
    case 'runner_busy':
      return t('errors.runner_busy')
    case 'runner_timeout':
      return t('errors.runner_timeout')
    case 'runner_outdated':
      return t('errors.runner_outdated')
    case 'runner_error':
      return t('errors.runner_error')
    case 'agent_not_set_up':
      return t('errors.agent_not_set_up')
    case 'agent_not_installed':
      return t('errors.agent_not_installed')
    case 'agent_outdated':
      return t('errors.agent_outdated')
    case 'agent_not_logged_in':
      return t('errors.agent_not_logged_in')
    case 'agent_other_login':
      return t('errors.agent_other_login')
    case 'agent_account_refused':
      return t('errors.agent_account_refused')
    case 'agent_usage_limit':
      return t('errors.agent_usage_limit')
    case 'agent_no_credit':
      return t('errors.agent_no_credit')
    case 'agent_model_unavailable':
      return t('errors.agent_model_unavailable')
    case 'agent_provider_error':
      return t('errors.agent_provider_error')
    case 'agent_tools_not_allowed':
      return t('errors.agent_tools_not_allowed')
    case 'agent_tools_missing':
      return t('errors.agent_tools_missing')
    case 'agent_session_lost':
      return t('errors.agent_session_lost')
    case 'agent_time_limit':
      return t('errors.agent_time_limit')
    case 'agent_tool_limit':
      return t('errors.agent_tool_limit')
    case 'agent_busy':
      return t('errors.agent_busy')
    case 'agent_chat_busy':
      return t('errors.agent_chat_busy')
    case 'agent_not_supported':
      return t('errors.agent_not_supported')
    case 'agent_tool_failed':
      return t('errors.agent_tool_failed')
    case 'agent_failed':
      return t('errors.agent_failed')
    case 'runner_name_invalid':
      return t('errors.runner_name_invalid')
    case 'runner_already_paired':
      return t('errors.runner_already_paired')
    case 'too_many_runners':
      return t('errors.too_many_runners')
    case 'not_logged_in':
      return t('errors.not_logged_in')
    case 'invalid_credentials':
      return t('errors.invalid_credentials')
    case 'invalid_email':
      return t('errors.invalid_email')
    case 'password_too_short':
      return t('errors.password_too_short')
    case 'password_too_long':
      return t('errors.password_too_long')
    case 'password_too_common':
      return t('errors.password_too_common')
    case 'wrong_password':
      return t('errors.wrong_password')
    case 'link_invalid':
      return t('errors.link_invalid')
    case 'oauth_state_invalid':
      return t('errors.oauth_state_invalid')
    case 'oauth_cancelled':
      return t('errors.oauth_cancelled')
    case 'oauth_failed':
      return t('errors.oauth_failed')
    case 'oauth_email_unverified':
      return t('errors.oauth_email_unverified')
    case 'oauth_account_exists':
      return t('errors.oauth_account_exists')
    case 'oauth_identity_taken':
      return t('errors.oauth_identity_taken')
    case 'oauth_provider_linked':
      return t('errors.oauth_provider_linked')
    case 'oauth_not_configured':
      return t('errors.oauth_not_configured')
    case 'source_auth_failed':
      return t('errors.source_auth_failed')
    case 'source_permission_denied':
      return t('errors.source_permission_denied')
    case 'signup_closed':
      return t('errors.signup_closed')
    case 'reauthentication_required':
      return t('errors.reauthentication_required')
    case 'last_login_method':
      return t('errors.last_login_method')
    case 'forbidden':
      return t('errors.forbidden')
    case 'already_a_member':
      return t('errors.already_a_member')
    case 'invitation_already_pending':
      return t('errors.invitation_already_pending')
    case 'project_member_limit_reached':
      return t('errors.project_member_limit_reached')
    case 'too_many_invitations':
      return t('errors.too_many_invitations')
    case 'owner_role_fixed':
      return t('errors.owner_role_fixed')
    case 'invitation_email_mismatch':
      return t('errors.invitation_email_mismatch')
    case 'project_name_invalid':
      return t('errors.project_name_invalid')
    case 'project_name_mismatch':
      return t('errors.project_name_mismatch')
    case 'runner_not_found':
      return t('errors.runner_not_found')
    case 'too_many_projects':
      return t('errors.too_many_projects')
    case 'display_name_invalid':
      return t('errors.display_name_invalid')
    case 'account_email_mismatch':
      return t('errors.account_email_mismatch')
    case 'project_runner_in_use':
      return t('errors.project_runner_in_use')
    case 'project_no_runner':
      return t('errors.project_no_runner')
    case 'project_runner_changed':
      return t('errors.project_runner_changed')
    case 'source_name_invalid':
      return t('errors.source_name_invalid')
    case 'source_name_taken':
      return t('errors.source_name_taken')
    case 'too_many_sources':
      return t('errors.too_many_sources')
    case 'connector_not_found':
      return t('errors.connector_not_found')
    case 'source_config_invalid':
      return t('errors.source_config_invalid')
    case 'secret_decryption_failed':
      return t('errors.secret_decryption_failed')
    case 'source_secret_required':
      return t('errors.source_secret_required')
    case 'invalid_catalog':
      return t('errors.invalid_catalog')
    case 'catalog_too_large':
      return t('errors.catalog_too_large')
    case 'discovery_interrupted':
      return t('errors.discovery_interrupted')
    case 'description_too_long':
      return t('errors.description_too_long')
    case 'file_name_invalid':
      return t('errors.file_name_invalid')
    case 'unsupported_format':
      return t('errors.unsupported_format')
    case 'file_empty':
      return t('errors.file_empty')
    case 'file_too_large':
      return t('errors.file_too_large')
    case 'piece_invalid':
      return t('errors.piece_invalid')
    case 'piece_checksum_mismatch':
      return t('errors.piece_checksum_mismatch')
    case 'too_many_uploads':
      return t('errors.too_many_uploads')
    case 'upload_incomplete':
      return t('errors.upload_incomplete')
    case 'file_busy':
      return t('errors.file_busy')
    case 'file_in_use':
      return t('errors.file_in_use')
    case 'selection_invalid':
      return t('errors.selection_invalid')
    case 'source_not_ready':
      return t('errors.source_not_ready')
    case 'preview_table_gone':
      return t('errors.preview_table_gone')
    case 'preview_no_right':
      return t('errors.preview_no_right')
    case 'preview_timeout':
      return t('errors.preview_timeout')
    case 'preview_unreachable':
      return t('errors.preview_unreachable')
    case 'preview_login_failed':
      return t('errors.preview_login_failed')
    case 'preview_tls_failed':
      return t('errors.preview_tls_failed')
    case 'preview_file_unreadable':
      return t('errors.preview_file_unreadable')
    case 'preview_cursor_invalid':
      return t('errors.preview_cursor_invalid')
    case 'preview_row_too_large':
      return t('errors.preview_row_too_large')
    case 'preview_failed':
      return t('errors.preview_failed')
    case 'sort_not_allowed':
      return t('errors.sort_not_allowed')
    case 'overloaded':
      return t('errors.overloaded')
    case 'too_many_queries':
      return t('errors.too_many_queries')
    case 'queue_timeout':
      return t('errors.queue_timeout')
    case 'query_timeout':
      return t('errors.query_timeout')
    case 'server_restarted':
      return t('errors.server_restarted')
    case 'cancel_unconfirmed':
      return t('errors.cancel_unconfirmed')
    case 'result_expired':
      return t('errors.result_expired')
    case 'row_too_large':
      return t('errors.row_too_large')
    case 'result_too_large':
      return t('errors.result_too_large')
    case 'too_many_columns':
      return t('errors.too_many_columns')
    case 'value_error':
      return t('errors.value_error')
    case 'missing_parameter':
      return t('errors.missing_parameter')
    case 'invalid_parameter':
      return t('errors.invalid_parameter')
    case 'reserved_parameter':
      return t('errors.reserved_parameter')
    case 'positional_parameter':
      return t('errors.positional_parameter')
    case 'ambiguous_parameter':
      return t('errors.ambiguous_parameter')
    case 'too_many_parameters':
      return t('errors.too_many_parameters')
    case 'sql_too_large':
      return t('errors.sql_too_large')
    case 'saved_query_name_invalid':
      return t('errors.saved_query_name_invalid')
    case 'saved_query_name_taken':
      return t('errors.saved_query_name_taken')
    case 'chat_title_invalid':
      return t('errors.chat_title_invalid')
    case 'chat_message_too_large':
      return t('errors.chat_message_too_large')
    case 'too_many_queued_messages':
      return t('errors.too_many_queued_messages')
    case 'chat_turn_not_retryable':
      return t('errors.chat_turn_not_retryable')
    case 'network_error':
      return t('errors.network_error')
    default:
      return t('errors.unknown')
  }
}
