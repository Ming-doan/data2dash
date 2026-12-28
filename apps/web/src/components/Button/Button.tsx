import type { JSX } from '@solidjs/web'
import { omit, Show } from 'solid-js'
import IconLoaderCircle from '~icons/lucide/loader-circle'
import { BUTTON_BASE_CLASSES, BUTTON_VARIANT_CLASSES, type ButtonVariant } from '../buttonVariants'
import { type LinkAttributes, safeRel } from '../linkAttributes'

export type { ButtonVariant }
export type ButtonSize = 'sm' | 'md' | 'lg'

export interface ButtonProps
  extends Omit<
      JSX.ButtonHTMLAttributes<HTMLButtonElement>,
      'children' | 'type' | 'tabindex' | 'onClick' | 'class'
    >,
    LinkAttributes {
  type?: 'button' | 'submit' | 'reset' | undefined
  tabindex?: number | string | undefined
  variant?: ButtonVariant | undefined
  size?: ButtonSize | undefined
  /** Keeps the focus on the button and ignores clicks. */
  loading?: boolean | undefined
  fullWidth?: boolean | undefined
  leadingIcon?: JSX.Element | undefined
  trailingIcon?: JSX.Element | undefined
  /**
   * Renders a link that looks like a button. The router takes a plain link to a page of the app.
   * For an address of the server, add `rel="external"` or `download`.
   */
  href?: string | undefined
  onClick?: ((event: MouseEvent) => void) | undefined
  class?: string | undefined
  children: JSX.Element
}

const SIZE_CLASSES: Record<ButtonSize, string> = {
  sm: 'h-7 px-2.5 text-xs gap-1.5',
  md: 'h-9 px-3.5 text-sm gap-2',
  lg: 'h-10 px-4 text-sm gap-2',
}

export function Button(props: ButtonProps) {
  const rest = omit(
    props,
    'variant',
    'size',
    'loading',
    'fullWidth',
    'leadingIcon',
    'trailingIcon',
    'href',
    'onClick',
    'children',
    'class',
    'type',
  )

  const variant = (): ButtonVariant => props.variant ?? 'secondary'

  const classes = () => [
    BUTTON_BASE_CLASSES,
    'min-w-0 max-w-full whitespace-nowrap',
    variant() === 'primary' ? 'font-semibold' : 'font-medium',
    BUTTON_VARIANT_CLASSES[variant()],
    SIZE_CLASSES[props.size ?? 'md'],
    props.fullWidth ? 'w-full' : undefined,
    props.class,
  ]

  const content = () => (
    <>
      <Show when={props.loading} fallback={props.leadingIcon}>
        <IconLoaderCircle class="size-4 shrink-0 animate-spin" aria-hidden="true" />
      </Show>
      <span class="min-w-0 truncate">{props.children}</span>
      {props.trailingIcon}
    </>
  )

  return (
    <Show
      when={props.href !== undefined && !props.disabled && !props.loading}
      fallback={
        <button
          {...rest}
          type={props.type ?? 'button'}
          aria-busy={props.loading ? 'true' : undefined}
          onClick={(event) => {
            // preventDefault also stops the form of a loading submit button.
            if (props.loading) event.preventDefault()
            else props.onClick?.(event)
          }}
          class={classes()}
        >
          {content()}
        </button>
      }
    >
      <a
        {...(rest as JSX.AnchorHTMLAttributes<HTMLAnchorElement>)}
        href={props.href}
        rel={safeRel(props.target, props.rel)}
        onClick={(event) => props.onClick?.(event)}
        class={classes()}
      >
        {content()}
      </a>
    </Show>
  )
}
