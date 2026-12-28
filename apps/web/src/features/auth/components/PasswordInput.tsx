import { createSignal } from 'solid-js'
import IconEye from '~icons/lucide/eye'
import IconEyeOff from '~icons/lucide/eye-off'
import { IconButton, Input } from '../../../components'
import { useI18n } from '../../../i18n/context'

export interface PasswordInputProps {
  id?: string | undefined
  name?: string | undefined
  label: string
  description?: string | undefined
  error?: string | undefined
  value: string
  autocomplete: 'current-password' | 'new-password'
  required?: boolean | undefined
  disabled?: boolean | undefined
  onChange: (value: string) => void
  onBlur?: (() => void) | undefined
  'data-testid'?: string | undefined
}

export function PasswordInput(props: PasswordInputProps) {
  const { t } = useI18n()
  const [visible, setVisible] = createSignal(false)

  return (
    <Input
      id={props.id}
      name={props.name}
      type={visible() ? 'text' : 'password'}
      label={props.label}
      description={props.description}
      error={props.error}
      value={props.value}
      autocomplete={props.autocomplete}
      required={props.required}
      disabled={props.disabled}
      onChange={props.onChange}
      onBlur={props.onBlur}
      data-testid={props['data-testid']}
      trailingAction={
        <IconButton
          size="sm"
          variant="ghost"
          label={visible() ? t('auth.actions.hidePassword') : t('auth.actions.showPassword')}
          aria-pressed={visible() ? 'true' : 'false'}
          disabled={props.disabled}
          onClick={() => setVisible((prev) => !prev)}
          icon={
            visible() ? (
              <IconEyeOff class="size-4" aria-hidden="true" />
            ) : (
              <IconEye class="size-4" aria-hidden="true" />
            )
          }
        />
      }
    />
  )
}
