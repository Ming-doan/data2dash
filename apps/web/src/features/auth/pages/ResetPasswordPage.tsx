import { useLocation } from '@solidjs/router'
import { createMemo, createSignal, Show } from 'solid-js'
import { ApiRequestError, translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { clearPendingEmail, resetPassword } from '../api'
import { AuthAlert } from '../components/AuthAlert'
import { AuthLayout } from '../components/AuthLayout'
import { PasswordInput } from '../components/PasswordInput'
import { useAuth } from '../context'
import { parseHashToken, validateNewPassword, validatePasswordConfirmation } from '../validation'

export default function ResetPasswordPage() {
  const { t } = useI18n()
  const auth = useAuth()
  const location = useLocation()

  const token = createMemo(() => parseHashToken(location.hash))
  const [password, setPassword] = createSignal('')
  const [confirmPassword, setConfirmPassword] = createSignal('')
  const [passwordError, setPasswordError] = createSignal<string | undefined>()
  const [confirmError, setConfirmError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [linkExpired, setLinkExpired] = createSignal(false)
  const [submitting, setSubmitting] = createSignal(false)
  const [completed, setCompleted] = createSignal(false)

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    const currentToken = token()
    if (!currentToken || submitting()) return

    setFormError(undefined)
    setLinkExpired(false)

    const passwordIssue = validateNewPassword(password())
    const nextPasswordError =
      passwordIssue === 'required'
        ? t('auth.validation.passwordRequired')
        : passwordIssue === 'too_short'
          ? t('errors.password_too_short')
          : passwordIssue === 'too_long'
            ? t('errors.password_too_long')
            : undefined

    const confirmIssue = validatePasswordConfirmation(password(), confirmPassword())
    const nextConfirmError =
      confirmIssue === 'required'
        ? t('auth.validation.confirmRequired')
        : confirmIssue === 'mismatch'
          ? t('auth.validation.passwordMismatch')
          : undefined

    setPasswordError(nextPasswordError)
    setConfirmError(nextConfirmError)
    if (nextPasswordError || nextConfirmError) return

    setSubmitting(true)
    try {
      await resetPassword(currentToken, password())
      clearPendingEmail()
      // Server ends all sessions when a password is reset.
      if (auth.user()) {
        await auth.refreshUser()
      }
      if (typeof window !== 'undefined') {
        window.history.replaceState(null, '', '/reset-password')
      }
      setCompleted(true)
    } catch (err) {
      if (
        err instanceof ApiRequestError &&
        (err.code === 'password_too_short' ||
          err.code === 'password_too_long' ||
          err.code === 'password_too_common')
      ) {
        setPasswordError(translateApiError(t, err))
      } else {
        setFormError(translateApiError(t, err))
        if (err instanceof ApiRequestError && err.code === 'link_invalid') {
          setLinkExpired(true)
        }
      }
    } finally {
      setSubmitting(false)
    }
  }

  const title = () => {
    if (completed()) return t('auth.reset.successTitle')
    if (!token()) return t('auth.reset.missingTokenTitle')
    return t('auth.reset.title')
  }

  const subtitle = () => {
    if (completed()) return t('auth.reset.successBody')
    if (!token()) return t('auth.reset.missingTokenBody')
    return t('auth.reset.subtitle')
  }

  return (
    <AuthLayout title={title()} subtitle={subtitle()} data-testid="reset-password-page">
      <Show when={completed()}>
        <div class="flex flex-col gap-3" data-testid="reset-success">
          <AuthAlert variant="ok" message={t('auth.reset.successBody')} />
          <Button variant="primary" fullWidth href="/login" data-testid="reset-login-link">
            {t('auth.actions.logIn')}
          </Button>
        </div>
      </Show>

      <Show when={!completed() && !token()}>
        <div class="flex flex-col gap-3" data-testid="reset-missing-token">
          <AuthAlert variant="err" message={t('auth.reset.missingTokenBody')} />
          <Button variant="primary" fullWidth href="/forgot-password">
            {t('auth.reset.requestNew')}
          </Button>
          <Button variant="secondary" fullWidth href="/login">
            {t('auth.actions.backToLogin')}
          </Button>
        </div>
      </Show>

      <Show when={!completed() && token()}>
        <Show when={formError()}>
          {(message) => <AuthAlert variant="err" message={message()} data-testid="auth-error" />}
        </Show>

        <Show when={linkExpired()}>
          <Button
            variant="secondary"
            fullWidth
            href="/forgot-password"
            data-testid="reset-request-new"
          >
            {t('auth.reset.requestNew')}
          </Button>
        </Show>

        <form novalidate onSubmit={(e) => void handleSubmit(e)} class="flex flex-col gap-4">
          <PasswordInput
            id="reset-password"
            name="new-password"
            autocomplete="new-password"
            label={t('auth.fields.newPasswordLabel')}
            description={t('auth.fields.passwordRule')}
            value={password()}
            error={passwordError()}
            required
            disabled={submitting()}
            onChange={(value) => {
              setPassword(value)
              if (passwordError()) setPasswordError(undefined)
            }}
            data-testid="reset-password"
          />

          <PasswordInput
            id="reset-confirm-password"
            name="confirm-password"
            autocomplete="new-password"
            label={t('auth.fields.confirmPasswordLabel')}
            value={confirmPassword()}
            error={confirmError()}
            required
            disabled={submitting()}
            onChange={(value) => {
              setConfirmPassword(value)
              if (confirmError()) setConfirmError(undefined)
            }}
            data-testid="reset-confirm-password"
          />

          <Button
            type="submit"
            variant="primary"
            fullWidth
            loading={submitting()}
            data-testid="reset-submit"
          >
            {submitting() ? t('auth.actions.resettingPassword') : t('auth.actions.resetPassword')}
          </Button>
        </form>
      </Show>
    </AuthLayout>
  )
}
