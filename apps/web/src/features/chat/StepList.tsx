import { createSignal, For, Show } from 'solid-js'
import IconCheck from '~icons/lucide/check'
import IconChevronDown from '~icons/lucide/chevron-down'
import IconChevronRight from '~icons/lucide/chevron-right'
import IconClock from '~icons/lucide/clock'
import IconX from '~icons/lucide/x'
import { useI18n } from '../../i18n/context'
import type { ChatStepDto } from './api'

export interface StepListProps {
  steps: readonly ChatStepDto[]
}

function stepLabel(t: ReturnType<typeof useI18n>['t'], tool: string): string {
  switch (tool) {
    case 'search_columns':
      return t('chat.tools.search_columns')
    case 'describe_tables':
      return t('chat.tools.describe_tables')
    case 'validate_sql':
      return t('chat.tools.validate_sql')
    case 'run_query':
      return t('chat.tools.run_query')
    case 'save_query':
      return t('chat.tools.save_query')
    case 'show_table':
      return t('chat.tools.show_table')
    case 'show_chart':
      return t('chat.tools.show_chart')
    case 'ask_user':
      return t('chat.tools.ask_user')
    default:
      return t('chat.tools.other', { tool })
  }
}

function StepRow(props: { step: ChatStepDto }) {
  const { t } = useI18n()
  const [sqlOpen, setSqlOpen] = createSignal(false)

  return (
    <div class="flex flex-col gap-1" data-testid="chat-step">
      <div class="flex flex-wrap items-center gap-2 text-xs">
        <span class="inline-flex items-center text-text-muted" aria-hidden="true">
          <Show
            when={props.step.ok !== null}
            fallback={<IconClock class="size-3.5 text-text-muted" />}
          >
            <Show
              when={props.step.ok === true}
              fallback={<IconX class="size-3.5 text-status-err" />}
            >
              <IconCheck class="size-3.5 text-status-ok" />
            </Show>
          </Show>
        </span>
        <span class="text-text">{stepLabel(t, props.step.tool)}</span>
        <Show when={props.step.sql}>
          <button
            type="button"
            class="inline-flex items-center gap-1 rounded-xs border border-border bg-surface px-1.5 py-0.5 text-xs text-text-muted hover:text-text"
            onClick={() => setSqlOpen((open) => !open)}
            aria-expanded={sqlOpen() ? 'true' : 'false'}
            data-testid="step-sql-toggle"
          >
            <Show
              when={sqlOpen()}
              fallback={<IconChevronRight class="size-3" aria-hidden="true" />}
            >
              <IconChevronDown class="size-3" aria-hidden="true" />
            </Show>
            {sqlOpen() ? t('chat.hideSql') : t('chat.showSql')}
          </button>
        </Show>
      </div>
      <Show when={sqlOpen() && props.step.sql}>
        {(sql) => (
          <pre
            class="m-0 overflow-x-auto rounded-sm border border-border bg-surface p-2 font-mono text-xs text-text"
            data-testid="step-sql-code"
          >
            <code>{sql()}</code>
          </pre>
        )}
      </Show>
    </div>
  )
}

export function StepList(props: StepListProps) {
  const { t } = useI18n()
  const [expanded, setExpanded] = createSignal(true)

  return (
    <Show when={props.steps.length > 0}>
      <div
        class="rounded-sm border border-border bg-surface-elevated px-3 py-2"
        data-testid="step-list"
      >
        <button
          type="button"
          class="flex w-full items-center justify-between gap-2 text-left text-xs font-medium text-text-muted hover:text-text"
          onClick={() => setExpanded((open) => !open)}
          aria-expanded={expanded() ? 'true' : 'false'}
          data-testid="step-list-toggle"
        >
          <span>{t('chat.stepsCount', { count: props.steps.length })}</span>
          <Show
            when={expanded()}
            fallback={<IconChevronRight class="size-3.5" aria-hidden="true" />}
          >
            <IconChevronDown class="size-3.5" aria-hidden="true" />
          </Show>
        </button>
        <Show when={expanded()}>
          <div class="mt-2 flex flex-col gap-1.5 border-t border-border pt-2">
            <For each={props.steps} keyed={(step) => step.call_id}>
              {(step) => <StepRow step={step()} />}
            </For>
          </div>
        </Show>
      </div>
    </Show>
  )
}
