import IconCheckCircle2 from '~icons/lucide/check-circle-2'
import IconInfo from '~icons/lucide/info'
import IconXCircle from '~icons/lucide/x-circle'

export type AuthAlertVariant = 'err' | 'ok' | 'info'

export interface AuthAlertProps {
  variant?: AuthAlertVariant | undefined
  message: string
  'data-testid'?: string | undefined
}

const VARIANT_CLASSES: Record<AuthAlertVariant, string> = {
  err: 'border-status-err bg-status-err-bg text-status-err',
  ok: 'border-status-ok bg-status-ok-bg text-status-ok',
  info: 'border-status-info bg-status-info-bg text-status-info',
}

export function AuthAlert(props: AuthAlertProps) {
  const variant = (): AuthAlertVariant => props.variant ?? 'err'

  return (
    <div
      role={variant() === 'err' ? 'alert' : 'status'}
      data-testid={props['data-testid']}
      class={[
        'flex items-start gap-2.5 rounded-sm border px-3 py-2.5 text-sm',
        VARIANT_CLASSES[variant()],
      ]}
    >
      <span class="mt-0.5 shrink-0" aria-hidden="true">
        {variant() === 'err' ? (
          <IconXCircle class="size-4" />
        ) : variant() === 'ok' ? (
          <IconCheckCircle2 class="size-4" />
        ) : (
          <IconInfo class="size-4" />
        )}
      </span>
      <span class="min-w-0 break-words text-text">{props.message}</span>
    </div>
  )
}
