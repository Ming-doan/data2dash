import { createEffect, createSignal, For, Show } from 'solid-js'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, Dialog, Input } from '../../components'
import { useI18n } from '../../i18n/context'
import { deleteAccount, fetchDeletionPreview, type SharedProjectSummary } from '../auth/api'
import { AuthAlert } from '../auth/components/AuthAlert'
import { PasswordInput } from '../auth/components/PasswordInput'

export interface DeleteAccountDialogProps {
  open: boolean
  email: string
  hasPassword: boolean
  onOpenChange: (open: boolean) => void
  onDeleted: () => void
  onLoginAgain: () => void
}

const DELETE_ACCOUNT_FORM_ID = 'delete-account-form'

export function DeleteAccountDialog(props: DeleteAccountDialogProps) {
  const { t } = useI18n()
  const [confirmEmail, setConfirmEmail] = createSignal('')
  const [password, setPassword] = createSignal('')
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>()
  const [staleLogin, setStaleLogin] = createSignal(false)
  const [offlineSecrets, setOfflineSecrets] = createSignal(false)
  const [sharedProjects, setSharedProjects] = createSignal<SharedProjectSummary[]>([])

  createEffect(
    () => props.open,
    (open) => {
      if (open) {
        setConfirmEmail('')
        setPassword('')
        setError(undefined)
        setStaleLogin(false)
        setSubmitting(false)
        setOfflineSecrets(false)
        setSharedProjects([])
        // Only a warning: deleting works without it.
        fetchDeletionPreview()
          .then((preview) => {
            setOfflineSecrets(preview.offline_secrets)
            setSharedProjects(preview.shared_projects ?? [])
          })
          .catch(() => {})
      }
    },
  )

  const emailMatches = () => confirmEmail().trim().toLowerCase() === props.email.toLowerCase()
  const canSubmit = () =>
    emailMatches() && (!props.hasPassword || password().length > 0) && !submitting()

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (!canSubmit()) return
    setSubmitting(true)
    setError(undefined)
    setStaleLogin(false)
    try {
      await deleteAccount({
        confirm_email: confirmEmail().trim(),
        ...(props.hasPassword ? { password: password() } : {}),
      })
      props.onDeleted()
    } catch (err) {
      setError(translateApiError(t, err))
      // With a password, typing it is the way to confirm.
      setStaleLogin(
        !props.hasPassword &&
          err instanceof ApiRequestError &&
          err.code === 'reauthentication_required',
      )
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog
      open={props.open}
      onOpenChange={(open) => {
        if (!submitting()) props.onOpenChange(open)
      }}
      title={t('settings.personal.deleteDialogTitle')}
      description={t('settings.personal.deleteDialogDescription')}
      size="sm"
      data-testid="delete-account-dialog"
      footer={
        <>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            disabled={submitting()}
          >
            {t('settings.personal.cancelAction')}
          </Button>
          <Button
            type="submit"
            form={DELETE_ACCOUNT_FORM_ID}
            variant="danger"
            size="sm"
            disabled={!canSubmit()}
            loading={submitting()}
            data-testid="delete-account-submit"
          >
            {t('settings.personal.deleteConfirmButton')}
          </Button>
        </>
      }
    >
      <form id={DELETE_ACCOUNT_FORM_ID} class="flex flex-col gap-3" onSubmit={handleSubmit}>
        <Show when={offlineSecrets()}>
          <AuthAlert variant="info" message={t('settings.personal.deleteOfflineSecrets')} />
        </Show>
        <Show when={sharedProjects().length > 0}>
          <div
            class="rounded-sm border border-border bg-status-warn-bg p-3 text-xs text-status-warn"
            data-testid="delete-account-shared-projects"
          >
            <p class="m-0 font-semibold">{t('settings.personal.deleteSharedProjectsWarning')}</p>
            <ul class="m-0 mt-1.5 list-disc pl-4">
              <For each={sharedProjects()}>{(project) => <li>{project.name}</li>}</For>
            </ul>
          </div>
        </Show>
        <Show when={error()}>{(message) => <AuthAlert variant="err" message={message()} />}</Show>
        <Show when={staleLogin()}>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onLoginAgain()}
            data-testid="delete-account-login-again"
          >
            {t('settings.personal.loginAgain')}
          </Button>
        </Show>

        <p class="m-0 text-xs text-text-muted">{t('settings.personal.deleteEmailPrompt')}</p>
        <div
          class="rounded-sm border border-border bg-surface px-2.5 py-2 font-mono text-sm text-text select-all break-all"
          data-testid="delete-account-target-email"
        >
          {props.email}
        </div>

        <Input
          id="delete-account-email-input"
          label={t('settings.personal.deleteEmailLabel')}
          value={confirmEmail()}
          onChange={(next) => {
            setConfirmEmail(next)
            if (error()) setError(undefined)
          }}
          autocomplete="off"
          required
          disabled={submitting()}
          data-testid="delete-account-email-input"
        />

        <Show when={props.hasPassword}>
          <PasswordInput
            id="delete-account-password-input"
            name="current-password"
            autocomplete="current-password"
            label={t('settings.personal.deletePasswordLabel')}
            value={password()}
            onChange={(next) => {
              setPassword(next)
              if (error()) setError(undefined)
            }}
            required
            disabled={submitting()}
            data-testid="delete-account-password-input"
          />
        </Show>
      </form>
    </Dialog>
  )
}
