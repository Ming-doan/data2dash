import { TextField as KobalteTextField } from '@kobalte/core/text-field'
import { Show } from 'solid-js'
import {
  FIELD_DESCRIPTION_CLASSES,
  FIELD_ERROR_CLASSES,
  FIELD_LABEL_CLASSES,
} from '../fieldClasses'
import { RequiredMark } from '../RequiredMark'

export interface TextareaProps {
  id?: string | undefined
  name?: string | undefined
  label: string
  /** The label stays the accessible name. */
  hideLabel?: boolean | undefined
  description?: string | undefined
  error?: string | undefined
  value?: string | undefined
  defaultValue?: string | undefined
  placeholder?: string | undefined
  rows?: number | undefined
  autoResize?: boolean | undefined
  submitOnEnter?: boolean | undefined
  required?: boolean | undefined
  disabled?: boolean | undefined
  readOnly?: boolean | undefined
  monospace?: boolean | undefined
  onChange?: ((value: string) => void) | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function Textarea(props: TextareaProps) {
  return (
    <KobalteTextField
      {...(props.name !== undefined ? { name: props.name } : {})}
      {...(props.value !== undefined ? { value: props.value } : {})}
      {...(props.defaultValue !== undefined ? { defaultValue: props.defaultValue } : {})}
      {...(props.onChange !== undefined ? { onChange: props.onChange } : {})}
      validationState={props.error ? 'invalid' : 'valid'}
      required={Boolean(props.required)}
      disabled={Boolean(props.disabled)}
      readOnly={Boolean(props.readOnly)}
      class={['flex w-full min-w-0 flex-col gap-1.5', props.class]}
    >
      <KobalteTextField.Label class={props.hideLabel ? 'sr-only' : FIELD_LABEL_CLASSES}>
        <span>{props.label}</span>
        <RequiredMark required={props.required} />
      </KobalteTextField.Label>

      <KobalteTextField.TextArea
        {...(props.id !== undefined ? { id: props.id } : {})}
        rows={props.rows ?? 4}
        autoResize={Boolean(props.autoResize)}
        submitOnEnter={Boolean(props.submitOnEnter)}
        placeholder={props.placeholder}
        data-testid={props['data-testid']}
        class={[
          'w-full resize-y rounded-sm border bg-bg px-2.5 py-2 text-sm text-text transition-colors placeholder:text-text-muted read-only:bg-surface disabled:cursor-not-allowed disabled:bg-surface-active disabled:opacity-60',
          props.error ? 'border-status-err' : 'border-border-strong hover:border-text',
          props.monospace ? 'font-mono' : 'font-sans',
        ]}
      />

      <Show when={props.description && !props.error}>
        <KobalteTextField.Description class={FIELD_DESCRIPTION_CLASSES}>
          {props.description}
        </KobalteTextField.Description>
      </Show>

      <Show when={props.error}>
        <KobalteTextField.ErrorMessage class={FIELD_ERROR_CLASSES}>
          {props.error}
        </KobalteTextField.ErrorMessage>
      </Show>
    </KobalteTextField>
  )
}
