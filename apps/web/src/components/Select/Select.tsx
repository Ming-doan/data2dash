import { Select as KobalteSelect } from '@kobalte/core/select'
import { createMemo, Show } from 'solid-js'
import IconCheck from '~icons/lucide/check'
import IconChevronDown from '~icons/lucide/chevron-down'
import IconLoaderCircle from '~icons/lucide/loader-circle'
import { useI18n } from '../../i18n/context'
import {
  FIELD_DESCRIPTION_CLASSES,
  FIELD_ERROR_CLASSES,
  FIELD_LABEL_CLASSES,
} from '../fieldClasses'
import { RequiredMark } from '../RequiredMark'

export interface SelectOption<V extends string = string> {
  value: V
  label: string
  disabled?: boolean | undefined
  description?: string | undefined
}

export interface SelectProps<V extends string = string> {
  id?: string | undefined
  name?: string | undefined
  label: string
  /** The label stays the accessible name. */
  hideLabel?: boolean | undefined
  description?: string | undefined
  error?: string | undefined
  placeholder?: string | undefined
  options: readonly SelectOption<V>[]
  value?: V | undefined
  defaultValue?: V | undefined
  onChange?: ((value: V) => void) | undefined
  disabled?: boolean | undefined
  required?: boolean | undefined
  /** The options are not there yet. */
  loading?: boolean | undefined
  class?: string | undefined
  triggerClass?: string | undefined
  'data-testid'?: string | undefined
}

export function Select<V extends string = string>(props: SelectProps<V>) {
  const { t } = useI18n()

  const selectedOption = createMemo(() => {
    if (props.value === undefined) return undefined
    return props.options.find((opt) => opt.value === props.value) ?? null
  })

  const defaultOption = createMemo(() => {
    if (props.defaultValue === undefined) return undefined
    return props.options.find((opt) => opt.value === props.defaultValue)
  })

  const initialOption = () => {
    const def = defaultOption()
    return def !== undefined ? { defaultValue: def } : {}
  }

  const controlledOption = () => {
    const val = selectedOption()
    return val !== undefined ? { value: val } : {}
  }

  return (
    <KobalteSelect<SelectOption<V>>
      {...(props.id !== undefined ? { id: props.id } : {})}
      {...(props.name !== undefined ? { name: props.name } : {})}
      multiple={false}
      options={[...props.options]}
      optionValue="value"
      optionTextValue="label"
      optionDisabled="disabled"
      {...controlledOption()}
      {...initialOption()}
      onChange={(next) => {
        if (next) props.onChange?.(next.value)
      }}
      placeholder={props.placeholder ?? t('ui.selectPlaceholder')}
      validationState={props.error ? 'invalid' : 'valid'}
      disabled={Boolean(props.disabled || props.loading)}
      required={Boolean(props.required)}
      itemComponent={(itemProps) => (
        <KobalteSelect.Item
          item={itemProps.item}
          class={[
            'flex items-center justify-between gap-2 px-2.5 py-2 text-sm text-text cursor-pointer select-none outline-none',
            'data-[highlighted]:bg-surface-hover data-[selected]:font-semibold',
            'data-[disabled]:opacity-45 data-[disabled]:cursor-not-allowed',
          ]}
        >
          {/* The description is part of the name, because it is visible text of the option. */}
          <KobalteSelect.ItemLabel class="min-w-0 flex-1">
            <span class="block truncate">{itemProps.item.rawValue.label}</span>
            <Show when={itemProps.item.rawValue.description}>
              <span class="block truncate text-xs text-text-muted">
                {itemProps.item.rawValue.description}
              </span>
            </Show>
          </KobalteSelect.ItemLabel>
          <KobalteSelect.ItemIndicator class="shrink-0 text-accent-fg">
            <IconCheck class="size-4" aria-hidden="true" />
          </KobalteSelect.ItemIndicator>
        </KobalteSelect.Item>
      )}
      class={['flex min-w-0 flex-col gap-1.5', props.class]}
    >
      <KobalteSelect.Label class={props.hideLabel ? 'sr-only' : FIELD_LABEL_CLASSES}>
        <span>{props.label}</span>
        <RequiredMark required={props.required} />
      </KobalteSelect.Label>

      <KobalteSelect.Trigger
        data-testid={props['data-testid']}
        aria-busy={props.loading ? 'true' : undefined}
        class={[
          'inline-flex h-9 min-w-0 items-center justify-between gap-2 rounded-sm border bg-bg px-2.5 text-sm text-text transition-colors disabled:cursor-not-allowed disabled:bg-surface-active disabled:opacity-60',
          props.error ? 'border-status-err' : 'border-border-strong not-disabled:hover:border-text',
          props.triggerClass,
        ]}
      >
        <KobalteSelect.Value<
          SelectOption<V>
        > class="truncate text-left data-[placeholder-shown]:text-text-muted">
          {(state) =>
            state.selectedOption()?.label ?? props.placeholder ?? t('ui.selectPlaceholder')
          }
        </KobalteSelect.Value>
        <Show
          when={!props.loading}
          fallback={
            <IconLoaderCircle
              class="size-4 shrink-0 animate-spin text-text-muted"
              aria-hidden="true"
            />
          }
        >
          <KobalteSelect.Icon class="shrink-0 text-text-muted">
            <IconChevronDown class="size-4" aria-hidden="true" />
          </KobalteSelect.Icon>
        </Show>
      </KobalteSelect.Trigger>

      <KobalteSelect.Portal>
        <KobalteSelect.Content class="z-50 max-h-64 min-w-[var(--kb-popper-anchor-width)] max-w-sm overflow-y-auto rounded-sm border border-border-strong bg-surface-elevated">
          <KobalteSelect.Listbox class="m-0 divide-y divide-border p-0 outline-none" />
        </KobalteSelect.Content>
      </KobalteSelect.Portal>

      <Show when={props.description && !props.error}>
        <KobalteSelect.Description class={FIELD_DESCRIPTION_CLASSES}>
          {props.description}
        </KobalteSelect.Description>
      </Show>

      <Show when={props.error}>
        <KobalteSelect.ErrorMessage class={FIELD_ERROR_CLASSES}>
          {props.error}
        </KobalteSelect.ErrorMessage>
      </Show>
    </KobalteSelect>
  )
}
