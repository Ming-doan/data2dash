import { createEffect, createSignal, For, Show } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { Button, Dialog } from '../../components'
import { useI18n } from '../../i18n/context'
import { type Runner, revokeRunner } from './api'

export interface RevokeRunnerDialogProps {
  runner: Runner | undefined
  onOpenChange: (open: boolean) => void
  onRevoked: (id: string) => void
}

export function RevokeRunnerDialog(props: RevokeRunnerDialogProps) {
  const { t } = useI18n()
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>(undefined)

  createEffect(
    () => props.runner?.id,
    () => {
      setError(undefined)
      setSubmitting(false)
    },
  )

  const revoke = async () => {
    const target = props.runner
    if (!target || submitting()) return
    setSubmitting(true)
    setError(undefined)
    try {
      await revokeRunner(target.id)
      props.onRevoked(target.id)
      props.onOpenChange(false)
    } catch (err) {
      setError(translateApiError(t, err))
    } finally {
      setSubmitting(false)
    }
  }

  const projects = () => props.runner?.projects ?? []

  return (
    <Dialog
      open={props.runner !== undefined}
      onOpenChange={props.onOpenChange}
      title={t('runners.revoke.title', { name: props.runner?.name ?? '' })}
      description={t('runners.revoke.description')}
      size="sm"
      data-testid="revoke-runner-dialog"
      footer={
        <>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            disabled={submitting()}
          >
            {t('runners.cancel')}
          </Button>
          <Button
            variant="danger"
            size="sm"
            loading={submitting()}
            onClick={() => void revoke()}
            data-testid="revoke-runner-submit"
          >
            {t('runners.revoke.confirm')}
          </Button>
        </>
      }
    >
      <Show
        when={projects().length > 0}
        fallback={<p class="m-0 text-sm text-text">{t('runners.revoke.noProjects')}</p>}
      >
        <p class="m-0 text-sm text-text">{t('runners.revoke.projects')}</p>
        <ul class="m-0 mt-2 list-inside list-disc text-sm text-text" data-testid="revoke-projects">
          <For each={projects()} keyed={(project) => project.id}>
            {(project) => <li class="break-words">{project().name}</li>}
          </For>
        </ul>
      </Show>
      <Show when={error()}>
        {(message) => (
          <p role="alert" class="m-0 mt-3 text-sm text-status-err">
            {message()}
          </p>
        )}
      </Show>
    </Dialog>
  )
}
