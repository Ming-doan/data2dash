import { Tooltip as KobalteTooltip } from '@kobalte/core/tooltip'
import type { JSX } from '@solidjs/web'
import { omit, Show } from 'solid-js'
import IconLoaderCircle from '~icons/lucide/loader-circle'
import { BUTTON_BASE_CLASSES, BUTTON_VARIANT_CLASSES, type ButtonVariant } from '../buttonVariants'
import { type LinkAttributes, safeRel } from '../linkAttributes'
import { createFocusTooltip } from '../Tooltip/focusTooltip'
import { TooltipBubble } from '../Tooltip/TooltipBubble'

export type IconButtonSize = 'sm' | 'md'

export interface IconButtonProps
  extends Omit<
      JSX.ButtonHTMLAttributes<HTMLButtonElement>,
      | 'children'
      | 'aria-label'
      | 'title'
      | 'type'
      | 'tabindex'
      | 'onClick'
      | 'onFocusIn'
      | 'disabled'
      | 'class'
    >,
    LinkAttributes {
  /** The accessible name and the tooltip. An icon button does not compile without it. */
  label: string
  icon: JSX.Element
  type?: 'button' | 'submit' | 'reset' | undefined
  tabindex?: number | string | undefined
  variant?: ButtonVariant | undefined
  size?: IconButtonSize | undefined
  /** A disabled button stays focusable, so its tooltip can still say what it is. */
  disabled?: boolean | undefined
  loading?: boolean | undefined
  /** Renders a link. */
  href?: string | undefined
  tooltipPlacement?: 'top' | 'bottom' | 'left' | 'right' | undefined
  onClick?: ((event: MouseEvent) => void) | undefined
  class?: string | undefined
}

const SIZE_CLASSES: Record<IconButtonSize, string> = {
  sm: 'size-7',
  md: 'size-9',
}

export function IconButton(props: IconButtonProps) {
  const rest = omit(
    props,
    'label',
    'icon',
    'type',
    'variant',
    'size',
    'disabled',
    'loading',
    'href',
    'tooltipPlacement',
    'onClick',
    'class',
  )

  const tooltip = createFocusTooltip()
  const inactive = () => Boolean(props.disabled || props.loading)
  const isLink = () => props.href !== undefined && !inactive()

  return (
    <KobalteTooltip
      open={tooltip.open()}
      onOpenChange={tooltip.setOpen}
      placement={props.tooltipPlacement ?? 'top'}
      openDelay={150}
      closeDelay={tooltip.closeDelay()}
    >
      <KobalteTooltip.Trigger
        {...(rest as Record<string, unknown>)}
        {...(isLink()
          ? { href: props.href, rel: safeRel(props.target, props.rel) }
          : { type: props.type ?? 'button' })}
        as={isLink() ? 'a' : 'button'}
        aria-label={props.label}
        aria-disabled={props.disabled ? 'true' : undefined}
        aria-busy={props.loading ? 'true' : undefined}
        onFocusIn={tooltip.onFocusIn}
        onClick={(event: MouseEvent) => {
          if (inactive()) event.preventDefault()
          else props.onClick?.(event)
        }}
        class={[
          BUTTON_BASE_CLASSES,
          'shrink-0',
          BUTTON_VARIANT_CLASSES[props.variant ?? 'secondary'],
          SIZE_CLASSES[props.size ?? 'md'],
          props.class,
        ]}
      >
        <Show when={props.loading} fallback={props.icon}>
          <IconLoaderCircle class="size-4 animate-spin" aria-hidden="true" />
        </Show>
      </KobalteTooltip.Trigger>
      <TooltipBubble>{props.label}</TooltipBubble>
    </KobalteTooltip>
  )
}
