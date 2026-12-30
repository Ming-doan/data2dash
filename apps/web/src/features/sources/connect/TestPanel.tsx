import { Match, Show, Switch } from 'solid-js'
import IconCircleCheck from '~icons/lucide/circle-check'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { TestResult } from '../api'
import { connectorFailure, type Failure, requestFailure } from '../errorText'
import { Working } from '../LoadState'
import { Notice } from '../Notice'
import type { TestState } from './createTest'

/** The result of the connection test: which part failed and what to do, never a raw text. */
export function TestPanel(props: { state: TestState; onRetry: () => void; onCancel: () => void }) {
  const { t } = useI18n()

  const done = (): TestResult | undefined =>
    props.state.status === 'done' ? props.state.result : undefined
  const failure = (): Failure | undefined => {
    const state = props.state
    if (state.status === 'failed') return requestFailure(t, state.error)
    if (state.status === 'timeout') {
      return { part: t('sources.failure.time'), fix: t('sources.failure.timeFix') }
    }
    if (state.status !== 'done' || state.result.ok) return undefined
    return state.result.error
      ? connectorFailure(t, state.result.error)
      : { part: t('sources.failure.other'), fix: t('sources.failure.otherFix') }
  }

  return (
    <div class="flex min-w-0 flex-col items-start gap-3" data-testid="source-test">
      <Switch>
        <Match when={props.state.status === 'running'}>
          <Working text={t('sources.test.running')} />
          <Button variant="secondary" size="sm" onClick={() => props.onCancel()}>
            {t('sources.test.cancel')}
          </Button>
        </Match>
        <Match when={props.state.status === 'cancelled'}>
          <p role="status" class="m-0 text-sm text-text">
            {t('sources.test.cancelled')}
          </p>
          <Button variant="secondary" size="sm" onClick={() => props.onRetry()}>
            {t('sources.test.again')}
          </Button>
        </Match>
        <Match when={failure()}>
          {(found) => (
            <>
              <div class="w-full" data-testid="test-failed">
                <Notice tone="err" title={t('sources.test.failed', { part: found().part })}>
                  <p class="m-0">{found().fix}</p>
                </Notice>
              </div>
              <Button variant="secondary" size="sm" onClick={() => props.onRetry()}>
                {t('sources.test.again')}
              </Button>
            </>
          )}
        </Match>
        <Match when={done()}>
          {(result) => (
            <p
              role="status"
              class="m-0 flex items-start gap-2 text-sm font-medium text-text"
              data-testid="test-ok"
            >
              <IconCircleCheck class="mt-0.5 size-4 shrink-0 text-status-ok" aria-hidden="true" />
              <span>
                {t('sources.test.ok')}
                <Show when={result().server_version}>
                  <span class="block font-mono text-xs font-normal text-text-muted">
                    {t('sources.test.version', { version: result().server_version ?? '' })}
                  </span>
                </Show>
              </span>
            </p>
          )}
        </Match>
      </Switch>
    </div>
  )
}
