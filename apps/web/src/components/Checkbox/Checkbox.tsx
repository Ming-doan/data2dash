import { Checkbox as KobalteCheckbox } from '@kobalte/core/checkbox'
import { Show } from 'solid-js'
import IconCheck from '~icons/lucide/check'
import IconMinus from '~icons/lucide/minus'
import { FIELD_DESCRIPTION_CLASSES, FIELD_ERROR_CLASSES } from '../fieldClasses'

export interface CheckboxProps {
  id?: string | undefined
  name?: string | undefined
  value?: string | undefined
  label: string
  description?: string | undefined
  error?: string | undefined
  checked?: boolean | undefined
  defaultChecked?: boolean | undefined
  indeterminate?: boolean | undefined
  onChange?: ((checked: boolean) => void) | undefined
  disabled?: boolean | undefined
  required?: boolean | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function Checkbox(props: CheckboxProps) {
  return (
    <KobalteCheckbox
      {...(props.id !== undefined ? { id: props.id } : {})}
      {...(props.name !== undefined ? { name: props.name } : {})}
      {...(props.value !== undefined ? { value: props.value } : {})}
      {...(props.checked !== undefined ? { checked: props.checked } : {})}
      {...(props.defaultChecked !== undefined ? { defaultChecked: props.defaultChecked } : {})}
      {...(props.onChange !== undefined ? { onChange: props.onChange } : {})}
      indeterminate={Boolean(props.indeterminate)}
      validationState={props.error ? 'invalid' : 'valid'}
      disabled={Boolean(props.disabled)}
      required={Boolean(props.required)}
      class={['flex flex-col gap-1', props.class]}
    >
      <div class="inline-flex items-start gap-2.5">
        <KobalteCheckbox.Input class="sr-only peer" data-testid={props['data-testid']} />
        <KobalteCheckbox.Control
          class={[
            'mt-0.5 size-4 shrink-0 border rounded-xs inline-flex items-center justify-center transition-colors cursor-pointer bg-bg hover:border-text',
            props.error ? 'border-status-err' : 'border-border-strong',
            'data-[checked]:bg-accent data-[checked]:border-accent data-[checked]:text-accent-text',
            'data-[indeterminate]:bg-accent data-[indeterminate]:border-accent data-[indeterminate]:text-accent-text',
            'peer-focus-visible:outline-2 peer-focus-visible:outline-focus-ring peer-focus-visible:outline-offset-2',
            'data-[disabled]:opacity-45 data-[disabled]:cursor-not-allowed',
          ]}
        >
          <KobalteCheckbox.Indicator>
            <Show
              when={props.indeterminate}
              fallback={<IconCheck class="size-3.5" aria-hidden="true" />}
            >
              <IconMinus class="size-3.5" aria-hidden="true" />
            </Show>
          </KobalteCheckbox.Indicator>
        </KobalteCheckbox.Control>
        <div class="flex flex-col min-w-0">
          <KobalteCheckbox.Label class="text-sm text-text leading-snug cursor-pointer data-[disabled]:opacity-50 data-[disabled]:cursor-not-allowed">
            {props.label}
          </KobalteCheckbox.Label>
          <Show when={props.description && !props.error}>
            <KobalteCheckbox.Description class={FIELD_DESCRIPTION_CLASSES}>
              {props.description}
            </KobalteCheckbox.Description>
          </Show>
        </div>
      </div>

      <Show when={props.error}>
        <KobalteCheckbox.ErrorMessage class={[FIELD_ERROR_CLASSES, 'pl-6.5']}>
          {props.error}
        </KobalteCheckbox.ErrorMessage>
      </Show>
    </KobalteCheckbox>
  )
}
