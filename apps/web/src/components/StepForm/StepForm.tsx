import { Steps as KobalteSteps, useStepsContext } from '@kobalte/core/steps'
import type { JSX } from '@solidjs/web'
import { createMemo, For, Show, untrack } from 'solid-js'
import IconCheck from '~icons/lucide/check'
import { useI18n } from '../../i18n/context'
import { Button } from '../Button/Button'
import { byId } from '../keys'

export interface StepDefinition {
  id: string
  title: string
  description?: string | undefined
  isValid?: (() => boolean) | undefined
  /** What the button to the next step does, when it does more than go on. */
  nextLabel?: string | undefined
  /**
   * Called once on each visit of the step. New steps with the same ID keep it, so read data that
   * changes through signals or stores. Keep typed values in the caller's state, so they are still
   * there after a step back.
   */
  content: () => JSX.Element
}

export interface StepFormProps {
  steps: readonly StepDefinition[]
  step?: number | undefined
  defaultStep?: number | undefined
  onStepChange?: ((index: number) => void) | undefined
  onComplete?: (() => void) | undefined
  /** `false` lets the user jump ahead. */
  linear?: boolean | undefined
  /** The button to the next step or to finish waits, and ignores clicks. */
  submitting?: boolean | undefined
  error?: string | undefined
  finishLabel?: string | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

function StepIndicatorNumber(props: { index: number }) {
  const ctx = useStepsContext()
  const isComplete = () => props.index < ctx.value()
  return (
    <Show when={isComplete()} fallback={String(props.index + 1).padStart(2, '0')}>
      <IconCheck class="size-3.5" aria-hidden="true" />
    </Show>
  )
}

function StepFormFooter(props: {
  count: number
  isStepValid: (index: number) => boolean
  nextLabel: (index: number) => string | undefined
  submitting?: boolean | undefined
  finishLabel?: string | undefined
  onComplete?: (() => void) | undefined
}) {
  const { t } = useI18n()
  const ctx = useStepsContext()
  const isLast = () => ctx.value() >= props.count - 1

  return (
    <div class="px-4 py-3 border-t border-border bg-surface flex flex-wrap items-center justify-between gap-3">
      <span class="font-mono text-xs whitespace-nowrap text-text-muted">
        {t('ui.stepProgress', {
          current: String(Math.min(ctx.value() + 1, props.count)),
          total: String(props.count),
        })}
      </span>
      <div class="flex items-center gap-2">
        <KobalteSteps.PrevTrigger
          as={(prevProps: Record<string, unknown>) => (
            <Button {...prevProps} variant="secondary" size="sm">
              {t('ui.stepPrevious')}
            </Button>
          )}
        />
        <Show
          when={!isLast()}
          fallback={
            <Button
              variant="primary"
              size="sm"
              loading={props.submitting}
              disabled={!props.isStepValid(ctx.value())}
              onClick={() => props.onComplete?.()}
              data-testid="stepform-finish"
            >
              {props.finishLabel ?? t('ui.stepFinish')}
            </Button>
          }
        >
          <KobalteSteps.NextTrigger
            as={(nextProps: Record<string, unknown>) => (
              <Button
                {...nextProps}
                variant="primary"
                size="sm"
                loading={props.submitting}
                disabled={!props.isStepValid(ctx.value())}
                data-testid="stepform-next"
              >
                {props.nextLabel(ctx.value()) ?? t('ui.stepNext')}
              </Button>
            )}
          />
        </Show>
      </div>
    </div>
  )
}

export function StepForm(props: StepFormProps) {
  // The caller's array is often built again on each read.
  const steps = createMemo(() => props.steps)
  const count = () => steps().length

  const isStepValid = (index: number): boolean => {
    const def = steps()[index]
    return def?.isValid ? def.isValid() : true
  }

  return (
    <KobalteSteps
      count={count()}
      {...(props.step !== undefined ? { value: props.step } : {})}
      defaultValue={props.defaultStep ?? 0}
      {...(props.onStepChange !== undefined ? { onChange: props.onStepChange } : {})}
      linear={props.linear ?? true}
      isStepValid={isStepValid}
      class={['flex min-w-0 flex-col rounded-sm border border-border bg-bg', props.class]}
      data-testid={props['data-testid']}
    >
      <KobalteSteps.List class="grid grid-cols-1 sm:grid-flow-col sm:auto-cols-fr border-b border-border bg-surface">
        <For each={steps()} keyed={byId}>
          {(stepItem, index) => (
            <KobalteSteps.Item
              index={index()}
              class="border-b sm:border-b-0 sm:border-r last:border-b-0 last:border-r-0 border-border"
            >
              <KobalteSteps.Trigger class="flex h-full w-full min-w-0 items-center gap-2.5 px-3.5 py-2.5 text-left transition-colors -outline-offset-2 hover:bg-surface-hover data-[current]:bg-bg">
                <KobalteSteps.Indicator class="size-6 shrink-0 border border-border-strong rounded-xs font-mono text-xs font-semibold flex items-center justify-center bg-bg text-text data-[current]:bg-accent data-[current]:border-accent data-[current]:text-accent-text data-[complete]:bg-text data-[complete]:text-bg data-[complete]:border-text">
                  <StepIndicatorNumber index={index()} />
                </KobalteSteps.Indicator>
                <div class="min-w-0">
                  <div class="text-xs font-semibold text-text truncate">{stepItem().title}</div>
                  <Show when={stepItem().description}>
                    {(desc) => <div class="text-xs text-text-muted truncate">{desc()}</div>}
                  </Show>
                </div>
              </KobalteSteps.Trigger>
            </KobalteSteps.Item>
          )}
        </For>
      </KobalteSteps.List>

      <div class="p-4 flex-1">
        <For each={steps()} keyed={byId}>
          {(stepItem, index) => (
            <KobalteSteps.Content index={index()} class="focus:outline-none">
              {untrack(() => stepItem().content())}
            </KobalteSteps.Content>
          )}
        </For>

        <Show when={props.error}>
          {(err) => (
            <div
              role="alert"
              class="mt-3 rounded-sm border border-status-err bg-status-err-bg px-3 py-2 text-xs font-medium text-status-err"
            >
              {err()}
            </div>
          )}
        </Show>
      </div>

      <StepFormFooter
        count={count()}
        isStepValid={isStepValid}
        nextLabel={(index) => steps()[index]?.nextLabel}
        submitting={props.submitting}
        finishLabel={props.finishLabel}
        onComplete={props.onComplete}
      />
    </KobalteSteps>
  )
}
