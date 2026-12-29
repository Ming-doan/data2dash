import { Show } from 'solid-js'
import { useI18n } from '../../i18n/context'
import { needsAction, RunnerBanner } from './RunnerBanner'
import { createRunnerList } from './runnerList'

/**
 * The banner of the runner that a project of the logged-in owner uses, or how to give it one.
 * Members do not see the runner of somebody else.
 */
export function ProjectRunner(props: {
  project: { id: string; role: string; runner_id: string | null }
}) {
  const { t } = useI18n()
  const list = createRunnerList(() => props.project.role === 'owner')
  const runner = () => list.runners()?.find((item) => item.id === props.project.runner_id)
  const attention = () => {
    const found = runner()
    return found && needsAction(found) ? found : undefined
  }

  return (
    <Show when={props.project.role === 'owner'}>
      <Show
        when={props.project.runner_id !== null}
        fallback={
          <p class="m-0 p-4 text-sm text-text" data-testid="project-no-runner">
            {t('runners.project.none')}{' '}
            <a
              class="font-medium text-accent-fg underline"
              href={`/projects/${props.project.id}/settings?tab=project`}
            >
              {t('runners.project.choose')}
            </a>
          </p>
        }
      >
        <Show when={attention()}>
          {(found) => (
            <div class="p-4">
              <RunnerBanner runner={found()} />
            </div>
          )}
        </Show>
      </Show>
    </Show>
  )
}
