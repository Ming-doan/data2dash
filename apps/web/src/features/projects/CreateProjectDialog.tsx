import { createEffect, createSignal } from 'solid-js'
import IconRefreshCw from '~icons/lucide/refresh-cw'
import { translateApiError } from '../../api/errors'
import { Button, Dialog, IconButton, Input, Select } from '../../components'
import { useI18n } from '../../i18n/context'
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

  createEffect(
    () => props.open,
    (open) => {
      if (open) {
        setName(randomProjectName())
        setError(undefined)
        setSubmitting(false)
      }
    },
  )

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (submitting()) return
    const trimmed = name().trim()
    if (trimmed.length === 0 || [...trimmed].length > 80) {
      setError(t('errors.project_name_invalid'))
      return
    }
    setSubmitting(true)
    setError(undefined)
    try {
      const created = await createProject({ name: trimmed })
      props.onCreated(created)
      props.onOpenChange(false)
    } catch (err) {
      setError(translateApiError(t, err))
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
        <Select
          label={t('projects.createDialog.runnerLabel')}
          placeholder={t('projects.createDialog.runnerPlaceholder')}
          description={t('projects.createDialog.runnerDescription')}
          options={[]}
          disabled
          data-testid="create-project-runner"
        />
      </form>
    </Dialog>
  )
}
