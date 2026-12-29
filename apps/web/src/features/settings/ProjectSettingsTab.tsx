import { useNavigate } from '@solidjs/router'
import { createEffect, createSignal, Show, untrack } from 'solid-js'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, Input, Select, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import { AuthAlert } from '../auth/components/AuthAlert'
import { type Project, updateProject } from '../projects/api'
import { DeleteProjectDialog } from '../projects/DeleteProjectDialog'
import { notifyProjectsChanged } from '../projects/projectEvents'

export interface ProjectSettingsTabProps {
  project: Project
  onProjectUpdated: (project: Project) => void
}

const MAX_NAME_CHARS = 80

export function ProjectSettingsTab(props: ProjectSettingsTabProps) {
  const { t } = useI18n()
  const navigate = useNavigate()

  const [name, setName] = createSignal(untrack(() => props.project.name))
  const [nameError, setNameError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [saving, setSaving] = createSignal(false)
  const [deleting, setDeleting] = createSignal(false)

  createEffect(
    () => props.project.id,
    () => {
      setName(props.project.name)
      setNameError(undefined)
      setFormError(undefined)
    },
  )

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (saving()) return

    setFormError(undefined)
    const trimmed = name().trim()
    const length = [...trimmed].length
    if (length < 1 || length > MAX_NAME_CHARS) {
      setNameError(t('errors.project_name_invalid'))
      return
    }
    setNameError(undefined)

    setSaving(true)
    try {
      const updated = await updateProject(props.project.id, { name: trimmed })
      setName(updated.name)
      props.onProjectUpdated(updated)
      notifyProjectsChanged()
      showToast({ title: t('settings.project.savedToast'), variant: 'ok' })
    } catch (err) {
      if (err instanceof ApiRequestError && err.code === 'project_name_invalid') {
        setNameError(translateApiError(t, err))
      } else {
        setFormError(translateApiError(t, err))
      }
    } finally {
      setSaving(false)
    }
  }

  return (
    <div class="d2d-grid border border-border" data-testid="settings-project-tab">
      <div class="p-4">
        <h2 class="m-0 text-base font-semibold text-text">{t('settings.project.title')}</h2>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.project.description')}</p>

        <Show when={formError()}>
          {(message) => (
            <div class="mt-4 max-w-lg">
              <AuthAlert variant="err" message={message()} />
            </div>
          )}
        </Show>

        <form onSubmit={(e) => void handleSubmit(e)} class="mt-4 flex max-w-lg flex-col gap-4">
          <Input
            id="settings-project-name"
            label={t('settings.project.nameLabel')}
            placeholder={t('settings.project.namePlaceholder')}
            value={name()}
            error={nameError()}
            required
            disabled={saving()}
            onChange={(value) => {
              setName(value)
              if (nameError()) setNameError(undefined)
            }}
            data-testid="settings-project-name"
          />

          <Select
            id="settings-project-runner"
            label={t('settings.project.runnerLabel')}
            placeholder={t('settings.project.runnerPlaceholder')}
            description={t('settings.project.runnerDescription')}
            options={[]}
            disabled
            data-testid="settings-project-runner"
          />

          <div class="flex items-center gap-2">
            <Button
              type="submit"
              variant="primary"
              size="sm"
              loading={saving()}
              data-testid="settings-project-save"
            >
              {saving() ? t('settings.project.saving') : t('settings.project.save')}
            </Button>
          </div>
        </form>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-4 p-4">
        <div class="min-w-0 max-w-lg">
          <h3 class="m-0 text-sm font-semibold text-status-err">
            {t('settings.project.dangerTitle')}
          </h3>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.project.dangerDescription')}</p>
        </div>
        <Button
          variant="danger"
          size="sm"
          onClick={() => setDeleting(true)}
          leadingIcon={<IconTrash2 class="size-3.5" aria-hidden="true" />}
          data-testid="settings-project-delete"
        >
          {t('settings.project.deleteAction')}
        </Button>
      </div>

      <DeleteProjectDialog
        project={deleting() ? props.project : null}
        onOpenChange={(open) => {
          if (!open) setDeleting(false)
        }}
        onDeleted={() => {
          setDeleting(false)
          notifyProjectsChanged()
          navigate('/app', { replace: true })
        }}
      />
    </div>
  )
}
