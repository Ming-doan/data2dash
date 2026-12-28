import { Tabs as KobalteTabs } from '@kobalte/core/tabs'
import type { JSX } from '@solidjs/web'
import { For, untrack } from 'solid-js'
import { CountChip } from '../CountChip'
import { byValue } from '../keys'

export interface TabItem {
  value: string
  label: string
  badge?: string | number | undefined
  disabled?: boolean | undefined
  /**
   * Called once each time the panel is shown. New items with the same value keep the panel, so
   * read data that changes through signals or stores, not through values copied into the item.
   */
  content: () => JSX.Element
}

export interface TabsProps {
  items: readonly TabItem[]
  value?: string | undefined
  defaultValue?: string | undefined
  onChange?: ((value: string) => void) | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function Tabs(props: TabsProps) {
  const defaultTabProp = () => {
    const val = props.defaultValue ?? props.items[0]?.value
    return val !== undefined ? { defaultValue: val } : {}
  }

  return (
    <KobalteTabs
      {...(props.value !== undefined ? { value: props.value } : {})}
      {...defaultTabProp()}
      {...(props.onChange !== undefined ? { onChange: props.onChange } : {})}
      class={['flex w-full min-w-0 flex-col', props.class]}
      data-testid={props['data-testid']}
    >
      <KobalteTabs.List class="relative flex items-stretch overflow-x-auto border-b border-border bg-bg">
        <For each={props.items} keyed={byValue}>
          {(item) => (
            <KobalteTabs.Trigger
              value={item().value}
              disabled={Boolean(item().disabled)}
              class="inline-flex items-center gap-2 whitespace-nowrap border-r border-border px-4 py-2.5 text-sm font-medium text-text-muted transition-colors -outline-offset-2 not-disabled:hover:bg-surface not-disabled:hover:text-text disabled:cursor-not-allowed disabled:opacity-45 data-[selected]:bg-surface data-[selected]:font-semibold data-[selected]:text-text"
            >
              <span>{item().label}</span>
              <CountChip value={item().badge} />
            </KobalteTabs.Trigger>
          )}
        </For>
        <KobalteTabs.Indicator class="absolute bottom-0 h-0.5 bg-accent transition-all duration-150" />
      </KobalteTabs.List>

      <For each={props.items} keyed={byValue}>
        {(item) => (
          <KobalteTabs.Content value={item().value} class="p-4">
            {untrack(() => item().content())}
          </KobalteTabs.Content>
        )}
      </For>
    </KobalteTabs>
  )
}
