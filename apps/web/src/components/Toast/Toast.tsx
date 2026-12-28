import { Toast as KobalteToast, toaster } from '@kobalte/core/toast'
import { Portal } from '@solidjs/web'
import { Show } from 'solid-js'
import IconAlertTriangle from '~icons/lucide/alert-triangle'
import IconCheckCircle2 from '~icons/lucide/check-circle-2'
import IconInfo from '~icons/lucide/info'
import IconX from '~icons/lucide/x'
import IconXCircle from '~icons/lucide/x-circle'
import { useI18n } from '../../i18n/context'
import { IconButton } from '../IconButton/IconButton'

export type ToastVariant = 'info' | 'ok' | 'warn' | 'err'

export interface ShowToastInput {
  title: string
  description?: string | undefined
  variant?: ToastVariant | undefined
  duration?: number | undefined
  persistent?: boolean | undefined
}

const VARIANT_STYLES: Record<ToastVariant, string> = {
  info: 'border-border-strong bg-surface-elevated text-text',
  ok: 'border-status-ok bg-status-ok-bg text-text',
  warn: 'border-status-warn bg-status-warn-bg text-text',
  err: 'border-status-err bg-status-err-bg text-text',
}

function ToastVariantIcon(props: { variant: ToastVariant }) {
  if (props.variant === 'ok') {
    return <IconCheckCircle2 class="size-4 text-status-ok shrink-0" aria-hidden="true" />
  }
  if (props.variant === 'warn') {
    return <IconAlertTriangle class="size-4 text-status-warn shrink-0" aria-hidden="true" />
  }
  if (props.variant === 'err') {
    return <IconXCircle class="size-4 text-status-err shrink-0" aria-hidden="true" />
  }
  return <IconInfo class="size-4 text-status-info shrink-0" aria-hidden="true" />
}

export function showToast(input: ShowToastInput): number {
  const variant = input.variant ?? 'info'
  return toaster.show((toastProps) => {
    const { t } = useI18n()
    return (
      <KobalteToast
        // Errors stay, so the list can grow past the screen. A new message scrolls into sight.
        ref={(el: HTMLElement) => queueMicrotask(() => el.scrollIntoView({ block: 'nearest' }))}
        toastId={toastProps.toastId}
        duration={input.duration ?? 5000}
        // An error stays until the user closes it.
        persistent={input.persistent ?? variant === 'err'}
        class={[
          'border rounded-sm p-3 flex items-start justify-between gap-3 w-80 max-w-[calc(100vw-2rem)]',
          VARIANT_STYLES[variant],
        ]}
      >
        <div class="flex items-start gap-2.5 min-w-0">
          <span class="mt-0.5">
            <ToastVariantIcon variant={variant} />
          </span>
          <div class="min-w-0 break-words">
            <KobalteToast.Title class="text-sm font-semibold text-text">
              {input.title}
            </KobalteToast.Title>
            <Show when={input.description}>
              {(desc) => (
                <KobalteToast.Description class="mt-0.5 text-xs text-text-muted">
                  {desc()}
                </KobalteToast.Description>
              )}
            </Show>
          </div>
        </div>
        <KobalteToast.CloseButton
          as={(closeProps: Record<string, unknown>) => (
            <IconButton
              {...closeProps}
              label={t('ui.close')}
              variant="ghost"
              size="sm"
              icon={<IconX class="size-3.5" aria-hidden="true" />}
            />
          )}
        />
      </KobalteToast>
    )
  })
}

export function dismissToast(id: number): void {
  toaster.dismiss(id)
}

export function clearToasts(): void {
  toaster.clear()
}

export function ToastRegion() {
  const { t } = useI18n()
  return (
    <Portal>
      {/* No small limit: errors that stay open would keep every later message hidden. */}
      <KobalteToast.Region aria-label={t('ui.notifications')} limit={100}>
        <KobalteToast.List class="fixed bottom-4 right-4 z-50 flex max-h-[calc(100vh-2rem)] flex-col gap-2 overflow-y-auto" />
      </KobalteToast.Region>
    </Portal>
  )
}
