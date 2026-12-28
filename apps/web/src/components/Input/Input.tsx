import { TextField as KobalteTextField } from '@kobalte/core/text-field'
import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import {
  FIELD_DESCRIPTION_CLASSES,
  FIELD_ERROR_CLASSES,
  FIELD_LABEL_CLASSES,
} from '../fieldClasses'
import { RequiredMark } from '../RequiredMark'

export interface InputProps {
  id?: string | undefined
  name?: string | undefined
  label: string
  /** The label stays the accessible name. */
  hideLabel?: boolean | undefined
  description?: string | undefined
  error?: string | undefined
  type?: 'text' | 'email' | 'password' | 'search' | 'url' | 'number' | 'date' | undefined
  min?: number | string | undefined
  max?: number | string | undefined
  maxlength?: number | undefined
  inputmode?: 'text' | 'numeric' | 'decimal' | 'email' | 'tel' | 'url' | 'search' | undefined
  /** The input element itself. */
  ref?: ((el: HTMLInputElement) => void) | undefined
  onKeyDown?: ((event: KeyboardEvent) => void) | undefined
  value?: string | undefined
  defaultValue?: string | undefined
  placeholder?: string | undefined
  autocomplete?: string | undefined
  required?: boolean | undefined
  disabled?: boolean | undefined
  readOnly?: boolean | undefined
  monospace?: boolean | undefined
  leadingIcon?: JSX.Element | undefined
  trailingAction?: JSX.Element | undefined
  onChange?: ((value: string) => void) | undefined
  onBlur?: (() => void) | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function Input(props: InputProps) {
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

      <div
        class={[
          'flex h-9 w-full items-center rounded-sm border text-text transition-colors',
          'has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-offset-1 has-[input:focus-visible]:outline-focus-ring',
          props.error ? 'border-status-err' : 'border-border-strong hover:border-text',
          props.disabled ? 'bg-surface-active opacity-60' : props.readOnly ? 'bg-surface' : 'bg-bg',
        ]}
      >
        <Show when={props.leadingIcon}>
          {(icon) => (
            <span class="flex shrink-0 items-center pl-2.5 text-text-muted" aria-hidden="true">
              {icon()}
            </span>
          )}
        </Show>

        <KobalteTextField.Input
          {...(props.id !== undefined ? { id: props.id } : {})}
          ref={(el: HTMLInputElement) => props.ref?.(el)}
          type={props.type ?? 'text'}
          min={props.min}
          max={props.max}
          maxlength={props.maxlength}
          inputmode={props.inputmode}
          onKeyDown={(event: KeyboardEvent) => props.onKeyDown?.(event)}
          placeholder={props.placeholder}
          autocomplete={props.autocomplete}
          onBlur={props.onBlur}
          data-testid={props['data-testid']}
          class={[
            'h-full w-full min-w-0 bg-transparent px-2.5 text-sm text-text outline-none text-ellipsis placeholder:text-text-muted disabled:cursor-not-allowed',
            props.monospace ? 'font-mono' : 'font-sans',
          ]}
        />

        <Show when={props.trailingAction}>
          {(action) => <span class="flex shrink-0 items-center pr-1">{action()}</span>}
        </Show>
      </div>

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
