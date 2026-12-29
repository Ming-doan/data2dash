import { useNavigate } from '@solidjs/router'
import { createEffect, createSignal, Show, untrack } from 'solid-js'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Badge, Button, Input, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import { AuthAlert } from '../auth/components/AuthAlert'
import { type Project, type ProjectRole, updateProject } from '../projects/api'
import { DeleteProjectDialog } from '../projects/DeleteProjectDialog'
import { notifyProjectsChanged } from '../projects/projectEvents'
import { NO_RUNNER, RunnerSelect } from '../runners/RunnerSelect'
import { createRunnerList } from '../runners/runnerList'
import { MembersSection } from './MembersSection'

export interface ProjectSettingsTabProps {
  project: Project
  currentUserId: string
  onProjectUpdated: (project: Project) => void
}

const MAX_NAME_CHARS = 80

function roleLabel(t: ReturnType<typeof useI18n>['t'], role: ProjectRole): string {
  switch (role) {
    case 'owner':
      return t('projects.roles.owner')
    case 'editor':
      return t('projects.roles.editor')
    case 'viewer':
      return t('projects.roles.viewer')
  }
}

export function ProjectSettingsTab(props: ProjectSettingsTabProps) {
  const { t } = useI18n()
  const navigate = useNavigate()

  const isOwner = () => props.project.role === 'owner'
  const [name, setName] = createSignal(untrack(() => props.project.name))
  const [nameError, setNameError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [saving, setSaving] = createSignal(false)
  const [deleting, setDeleting] = createSignal(false)
  const runners = createRunnerList(isOwner)
  // Nothing until the owner picks one, so that a change from elsewhere shows.
  const [picked, setPicked] = createSignal<string | undefined>()
  const runnerId = () => picked() ?? props.project.runner_id ?? NO_RUNNER

  createEffect(
    () => props.project.id,
    () => {
      setName(props.project.name)
      setNameError(undefined)
      setFormError(undefined)
      setPicked(undefined)
    },
  )

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (!isOwner() || saving()) return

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
      const chosen = runnerId()
      const runner = chosen === NO_RUNNER ? null : chosen
      const updated = await updateProject(props.project.id, {
        name: trimmed,
        ...(runner === props.project.runner_id ? {} : { runner_id: runner }),
      })
      setPicked(undefined)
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
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 class="m-0 text-base font-semibold text-text">{t('settings.project.title')}</h2>
            <p class="m-0 mt-1 text-sm text-text-muted">
              {isOwner()
                ? t('settings.project.description')
                : t('settings.project.memberDescription')}
            </p>
          </div>
          <Badge variant={isOwner() ? 'accent' : 'neutral'} data-testid="settings-project-role">
            {roleLabel(t, props.project.role)}
          </Badge>
        </div>

        <Show
          when={isOwner()}
          fallback={
            <dl class="mt-4 grid max-w-lg gap-3 text-sm" data-testid="settings-project-readonly">
              <div class="flex flex-col gap-1">
                <dt class="text-xs font-medium text-text-muted">
                  {t('settings.project.nameLabel')}
                </dt>
                <dd class="m-0 font-medium text-text break-words">{props.project.name}</dd>
              </div>
              <div class="flex flex-col gap-1">
                <dt class="text-xs font-medium text-text-muted">
                  {t('settings.project.ownerLabel')}
                </dt>
                <dd class="m-0 text-text">
                  {props.project.owner_name?.trim() || t('projects.unnamedOwner')}
                </dd>
              </div>
            </dl>
          }
        >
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

            <RunnerSelect
              label={t('settings.project.runnerLabel')}
              description={t('settings.project.runnerDescription')}
              runners={runners.runners()}
              error={runners.error()}
              onRetry={() => void runners.reload()}
              value={runnerId()}
              onChange={setPicked}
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
        </Show>
      </div>

      <MembersSection
        project={props.project}
        currentUserId={props.currentUserId}
        onLeft={() => navigate('/app', { replace: true })}
      />

      <Show when={isOwner()}>
        <div class="flex flex-wrap items-center justify-between gap-4 p-4">
          <div class="min-w-0 max-w-lg">
            <h3 class="m-0 text-sm font-semibold text-status-err">
              {t('settings.project.dangerTitle')}
            </h3>
            <p class="m-0 mt-1 text-sm text-text-muted">
              {t('settings.project.dangerDescription')}
            </p>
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
      </Show>
    </div>
  )
}
