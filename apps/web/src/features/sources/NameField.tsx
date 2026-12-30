import { Input } from '../../components'
import { useI18n } from '../../i18n/context'
import { holdsPassword } from './connectionUrl'
import { MAX_SOURCE_NAME } from './sourceName'

export function nameAllowed(name: string): boolean {
  const trimmed = name.trim()
  return trimmed !== '' && [...trimmed].length <= MAX_SOURCE_NAME && !holdsPassword(trimmed)
}

export function NameField(props: { value: string; onChange: (value: string) => void }) {
  const { t } = useI18n()
  return (
    <Input
      label={t('sources.name.label')}
      description={t('sources.name.help')}
      error={
        nameAllowed(props.value)
          ? undefined
          : t('sources.name.invalid', { limit: String(MAX_SOURCE_NAME) })
      }
      required
      autocomplete="off"
      maxlength={MAX_SOURCE_NAME}
      value={props.value}
      onChange={(value) => props.onChange(value)}
      class="max-w-md"
    />
  )
}
