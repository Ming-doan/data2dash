import type { components } from '../../api/schema.d'
import type { AppTranslator } from '../../i18n/types'

export type FileError = components['schemas']['FileError']

export function fileErrorText(t: AppTranslator, error: FileError | null | undefined): string {
  const params = { column: error?.column ?? '', count: String(error?.count ?? 0) }
  switch (error?.code) {
    case 'file_corrupted':
      return t('sources.fileError.corrupted')
    case 'file_empty':
      return t('errors.file_empty')
    case 'unsupported_format':
      return t('errors.unsupported_format')
    case 'encoding_invalid':
      return t('sources.fileError.encoding')
    case 'too_many_rows':
      return t('sources.fileError.rows')
    case 'too_many_columns':
      return t('sources.fileError.columns')
    case 'too_many_sheets':
      return t('sources.fileError.sheets')
    case 'too_many_tables':
      return t('sources.fileError.tables')
    case 'unpacked_too_large':
      return t('sources.fileError.unpacked')
    case 'values_do_not_fit':
      return t('sources.fileError.values', params)
    case 'table_choice_invalid':
      return t('sources.fileError.choice')
    case 'worker_timeout':
      return t('sources.fileError.timeout')
    case 'worker_out_of_memory':
      return t('sources.fileError.memory')
    case 'interrupted':
      return t('sources.fileError.interrupted')
    default:
      return t('sources.fileError.other')
  }
}
