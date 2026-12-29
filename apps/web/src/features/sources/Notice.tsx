import type { JSX } from '@solidjs/web'
import IconTriangleAlert from '~icons/lucide/triangle-alert'

/** A block that warns or reports a failure. The icon and the title say it, not only the color. */
export function Notice(props: {
  tone: 'warn' | 'err'
  title: string
  'data-testid'?: string | undefined
  children?: JSX.Element
}) {
  return (
    <div
      role={props.tone === 'err' ? 'alert' : 'status'}
      class={[
        'flex items-start gap-2.5 rounded-sm border px-3 py-2.5 text-sm text-text',
        props.tone === 'err'
          ? 'border-status-err bg-status-err-bg'
          : 'border-status-warn bg-status-warn-bg',
      ]}
      data-testid={props['data-testid']}
    >
      <IconTriangleAlert
        class={[
          'mt-0.5 size-4 shrink-0',
          props.tone === 'err' ? 'text-status-err' : 'text-status-warn',
        ]}
        aria-hidden="true"
      />
      <div class="flex min-w-0 flex-1 flex-col items-start gap-1.5 break-words">
        <p class="m-0 font-semibold">{props.title}</p>
        {props.children}
      </div>
    </div>
  )
}
