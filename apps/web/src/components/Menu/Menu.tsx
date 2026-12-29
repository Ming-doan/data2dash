import { DropdownMenu as KobalteMenu } from '@kobalte/core/dropdown-menu'
import type { JSX } from '@solidjs/web'
import { For, Show } from 'solid-js'
import IconChevronDown from '~icons/lucide/chevron-down'
import { Button, type ButtonSize, type ButtonVariant } from '../Button/Button'
import { IconButton, type IconButtonSize } from '../IconButton/IconButton'
import { byId } from '../keys'

export interface MenuActionItem {
  type?: 'item' | undefined
  id: string
  label: string
  icon?: JSX.Element | undefined
  shortcut?: string | undefined
  danger?: boolean | undefined
  disabled?: boolean | undefined
  onSelect: () => void
}

export interface MenuSeparatorItem {
  type: 'separator'
  id: string
}

export type MenuItemEntry = MenuActionItem | MenuSeparatorItem

/** A text button with an arrow, or an icon button that has the label as its name. */
type MenuTrigger =
  | {
      iconOnly: true
      icon: JSX.Element
      size?: IconButtonSize | undefined
      tooltipPlacement?: 'top' | 'bottom' | 'left' | 'right' | undefined
    }
  | { iconOnly?: false | undefined; icon?: JSX.Element | undefined; size?: ButtonSize | undefined }

export type MenuProps = MenuTrigger & {
  label: string
  variant?: ButtonVariant | undefined
  items: readonly MenuItemEntry[]
  placement?:
    | 'bottom-start'
    | 'bottom-end'
    | 'top-start'
    | 'top-end'
    | 'right-start'
    | 'right-end'
    | undefined
  triggerClass?: string | undefined
  'data-testid'?: string | undefined
  triggerTestId?: string | undefined
}

export function Menu(props: MenuProps) {
  let chosen: (() => void) | undefined

  /*
   * The closing menu gives the focus back to its trigger right after this call. The action runs
   * after that, so an overlay that it opens takes the focus last and returns it to the trigger.
   */
  const runChosen = () => {
    const action = chosen
    chosen = undefined
    if (action) queueMicrotask(action)
  }

  const trigger = (triggerProps: Record<string, unknown>) =>
    props.iconOnly ? (
      <IconButton
        {...triggerProps}
        label={props.label}
        icon={props.icon}
        variant={props.variant}
        size={props.size}
        tooltipPlacement={props.tooltipPlacement}
        data-testid={props.triggerTestId}
      />
    ) : (
      <Button
        {...triggerProps}
        variant={props.variant}
        size={props.size ?? 'sm'}
        leadingIcon={props.icon}
        trailingIcon={<IconChevronDown class="size-3.5 shrink-0" aria-hidden="true" />}
        class={props.triggerClass}
        data-testid={props.triggerTestId}
      >
        {props.label}
      </Button>
    )

  return (
    <KobalteMenu placement={props.placement ?? 'bottom-start'}>
      <KobalteMenu.Trigger as={trigger} />
      <KobalteMenu.Portal>
        <KobalteMenu.Content
          data-testid={props['data-testid']}
          // The focus trap would focus the menu before it is placed, which scrolls the page to the
          // top. The menu takes the focus itself, without scrolling.
          onOpenAutoFocus={(event: Event) => event.preventDefault()}
          onCloseAutoFocus={runChosen}
          class="z-50 min-w-48 max-w-xs rounded-sm border border-border-strong bg-surface-elevated py-1 text-sm text-text outline-none"
        >
          <For each={props.items} keyed={byId}>
            {(entry) => {
              const item = () => entry() as MenuActionItem
              return (
                <Show
                  when={entry().type !== 'separator'}
                  fallback={<KobalteMenu.Separator class="my-1 h-px border-0 bg-border" />}
                >
                  <KobalteMenu.Item
                    disabled={Boolean(item().disabled)}
                    onSelect={() => {
                      chosen = item().onSelect
                    }}
                    class={[
                      'flex cursor-pointer select-none items-center justify-between gap-3 px-3 py-1.5 outline-none data-[highlighted]:bg-surface-hover data-[disabled]:cursor-not-allowed data-[disabled]:opacity-45',
                      item().danger ? 'text-status-err' : 'text-text',
                    ]}
                  >
                    <span class="flex min-w-0 items-center gap-2">
                      <Show when={item().icon}>
                        {(icon) => (
                          <span class="flex shrink-0 items-center" aria-hidden="true">
                            {icon()}
                          </span>
                        )}
                      </Show>
                      <span class="truncate">{item().label}</span>
                    </span>
                    <Show when={item().shortcut}>
                      <span class="shrink-0 font-mono text-xs text-text-muted" aria-hidden="true">
                        {item().shortcut}
                      </span>
                    </Show>
                  </KobalteMenu.Item>
                </Show>
              )
            }}
          </For>
        </KobalteMenu.Content>
      </KobalteMenu.Portal>
    </KobalteMenu>
  )
}
