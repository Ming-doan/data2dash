export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger'

export const BUTTON_BASE_CLASSES =
  'inline-flex items-center justify-center border rounded-sm transition-colors select-none no-underline disabled:opacity-45 disabled:cursor-not-allowed aria-disabled:opacity-45 aria-disabled:cursor-not-allowed aria-busy:cursor-wait'

export const BUTTON_VARIANT_CLASSES: Record<ButtonVariant, string> = {
  primary:
    'bg-accent text-accent-text border-accent not-disabled:hover:bg-accent-hover not-disabled:active:bg-accent-active',
  secondary:
    'bg-surface text-text border-border not-disabled:hover:bg-surface-hover not-disabled:active:bg-surface-active',
  ghost:
    'bg-transparent text-text border-transparent not-disabled:hover:bg-surface-hover not-disabled:active:bg-surface-active',
  danger:
    'bg-status-err-bg text-status-err border-status-err not-disabled:hover:bg-surface-hover not-disabled:active:bg-surface-active',
}
