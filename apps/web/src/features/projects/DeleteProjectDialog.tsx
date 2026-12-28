import { createEffect, createSignal } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { Button, Dialog, Input } from '../../components'
import { useI18n } from '../../i18n/context'
import { deleteProject, type Project } from './api'

export interface DeleteProjectDialogProps {
  project: Project | null
  onOpenChange: (open: boolean) => void
  onDeleted: (projectId: string) => void
}

const DELETE_FORM_ID = 'delete-project-form'

export function DeleteProjectDialog(props: DeleteProjectDialogProps) {
  const { t } = useI18n()
  const [confirmName, setConfirmName] = createSignal('')
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>(undefined)

  createEffect(
    () => props.project?.id,
    () => {
      setConfirmName('')
      setError(undefined)
      setSubmitting(false)
    },
  )

  const matches = () => props.project !== null && confirmName() === props.project.name

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    const target = props.project
    if (!target || !matches() || submitting()) return
    setSubmitting(true)
    setError(undefined)
    try {
      await deleteProject(target.id, confirmName())
      props.onDeleted(target.id)
      props.onOpenChange(false)
    } catch (err) {
      setError(translateApiError(t, err))
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog
      open={props.project !== null}
      onOpenChange={(open) => {
        if (!open) props.onOpenChange(false)
      }}
      title={t('projects.deleteDialog.title')}
      description={t('projects.deleteDialog.description')}
      size="sm"
      data-testid="delete-project-dialog"
      footer={
        <>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            disabled={submitting()}
          >
            {t('projects.deleteDialog.cancel')}
          </Button>
          <Button
            type="submit"
            form={DELETE_FORM_ID}
            variant="danger"
            size="sm"
            disabled={!matches()}
            loading={submitting()}
            data-testid="delete-project-submit"
          >
            {t('projects.deleteDialog.confirm')}
          </Button>
        </>
      }
    >
      <form id={DELETE_FORM_ID} class="flex flex-col gap-3" onSubmit={handleSubmit}>
        <p class="m-0 text-xs text-text-muted">{t('projects.deleteDialog.prompt')}</p>
        <div
          class="rounded-sm border border-border bg-surface px-2.5 py-2 font-mono text-sm text-text select-all break-words"
          data-testid="delete-project-target-name"
        >
          {props.project?.name ?? ''}
        </div>
        <Input
          label={t('projects.deleteDialog.inputLabel')}
          value={confirmName()}
          onChange={(next) => {
            setConfirmName(next)
            if (error()) setError(undefined)
          }}
          error={error()}
          autocomplete="off"
          data-testid="delete-project-confirm-input"
        />
      </form>
    </Dialog>
  )
}
