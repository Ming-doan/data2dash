import { createEffect, createSignal, Show } from 'solid-js'
import IconRefreshCw from '~icons/lucide/refresh-cw'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, Dialog, IconButton, Input } from '../../components'
import { useI18n } from '../../i18n/context'
import { NO_RUNNER, RunnerSelect } from '../runners/RunnerSelect'
import { createRunnerList } from '../runners/runnerList'
import { createProject, type Project } from './api'
import { randomProjectName } from './defaultName'

export interface CreateProjectDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  onCreated: (project: Project) => void
}

const CREATE_FORM_ID = 'create-project-form'

export function CreateProjectDialog(props: CreateProjectDialogProps) {
  const { t } = useI18n()
  const [name, setName] = createSignal(randomProjectName())
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>(undefined)
  const [formError, setFormError] = createSignal<string | undefined>(undefined)
  const [picked, setPicked] = createSignal<string | undefined>(undefined)
  const list = createRunnerList(() => props.open)

  // Without a choice, the only paired runner is taken.
  const runnerId = () => {
    const paired = (list.runners() ?? []).filter((runner) => runner.status !== 'not_paired')
    const chosen = picked() ?? (paired.length === 1 ? paired[0]?.id : undefined)
    return paired.some((runner) => runner.id === chosen) ? (chosen as string) : NO_RUNNER
  }

  // While the runners are unknown, a new project would get none without a word.
  const runnersUnknown = () =>
    list.runners() === undefined || (list.error() !== undefined && runnerId() === NO_RUNNER)

  createEffect(
    () => props.open,
    (open) => {
      if (open) {
        setName(randomProjectName())
        setError(undefined)
        setFormError(undefined)
        setPicked(undefined)
        setSubmitting(false)
      }
    },
  )

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (submitting() || runnersUnknown()) return
    const trimmed = name().trim()
    if (trimmed.length === 0 || [...trimmed].length > 80) {
      setError(t('errors.project_name_invalid'))
      return
    }
    setSubmitting(true)
    setError(undefined)
    setFormError(undefined)
    const runner = runnerId()
    try {
      const created = await createProject({
        name: trimmed,
        ...(runner === NO_RUNNER ? {} : { runner_id: runner }),
      })
      props.onCreated(created)
      props.onOpenChange(false)
    } catch (err) {
      if (err instanceof ApiRequestError && err.code === 'project_name_invalid') {
        setError(translateApiError(t, err))
      } else {
        setFormError(translateApiError(t, err))
        void list.reload()
      }
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={t('projects.createDialog.title')}
      description={t('projects.createDialog.description')}
      size="sm"
      data-testid="create-project-dialog"
      footer={
        <>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            disabled={submitting()}
          >
            {t('projects.createDialog.cancel')}
          </Button>
          <Button
            type="submit"
            form={CREATE_FORM_ID}
            variant="primary"
            size="sm"
            loading={submitting()}
            disabled={runnersUnknown()}
            data-testid="create-project-submit"
          >
            {t('projects.createDialog.confirm')}
          </Button>
        </>
      }
    >
      <form id={CREATE_FORM_ID} class="flex flex-col gap-4" onSubmit={handleSubmit}>
        <Input
          label={t('projects.createDialog.nameLabel')}
          placeholder={t('projects.createDialog.namePlaceholder')}
          value={name()}
          onChange={(next) => {
            setName(next)
            if (error()) setError(undefined)
          }}
          maxlength={80}
          required
          error={error()}
          data-testid="create-project-name"
          trailingAction={
            <IconButton
              label={t('projects.createDialog.reroll')}
              variant="ghost"
              size="sm"
              icon={<IconRefreshCw class="size-3.5" aria-hidden="true" />}
              onClick={() => {
                setName(randomProjectName())
                setError(undefined)
              }}
              data-testid="create-project-reroll"
            />
          }
        />
        <RunnerSelect
          label={t('projects.createDialog.runnerLabel')}
          description={t('projects.createDialog.runnerDescription')}
          runners={list.runners()}
          error={list.error()}
          onRetry={() => void list.reload()}
          value={runnerId()}
          onChange={setPicked}
          data-testid="create-project-runner"
        />
        <Show when={formError()}>
          {(message) => (
            <p role="alert" class="m-0 text-sm text-status-err">
              {message()}
            </p>
          )}
        </Show>
      </form>
    </Dialog>
  )
}
