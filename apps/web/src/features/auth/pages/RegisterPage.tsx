import { useNavigate } from '@solidjs/router'
import { createSignal, Show } from 'solid-js'
import { ApiRequestError, translateApiError } from '../../../api/errors'
import { Button, Input } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { registerEmail, savePendingEmail } from '../api'
import { AuthAlert } from '../components/AuthAlert'
import { AuthLayout } from '../components/AuthLayout'
import { OAuthButtons } from '../components/OAuthButtons'
import { validateEmail } from '../validation'

export default function RegisterPage() {
  const { t, locale } = useI18n()
  const navigate = useNavigate()

  const [email, setEmail] = createSignal('')
  const [emailError, setEmailError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [submitting, setSubmitting] = createSignal(false)

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (submitting()) return

    setFormError(undefined)
    const trimmedEmail = email().trim()
    const issue = validateEmail(trimmedEmail)
    if (issue === 'required') {
      setEmailError(t('auth.validation.emailRequired'))
      return
    }
    if (issue === 'invalid') {
      setEmailError(t('auth.validation.emailInvalid'))
      return
    }
    setEmailError(undefined)

    setSubmitting(true)
    try {
      await registerEmail(trimmedEmail, locale())
      savePendingEmail({ email: trimmedEmail, mode: 'register' })
      navigate('/check-email?type=register')
    } catch (err) {
      if (err instanceof ApiRequestError && err.code === 'invalid_email') {
        setEmailError(translateApiError(t, err))
      } else {
        setFormError(translateApiError(t, err))
      }
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <AuthLayout
      title={t('auth.register.title')}
      subtitle={t('auth.register.subtitle')}
      data-testid="register-page"
    >
      <Show when={formError()}>
        {(message) => <AuthAlert variant="err" message={message()} data-testid="auth-error" />}
      </Show>

      <form novalidate onSubmit={(e) => void handleSubmit(e)} class="flex flex-col gap-4">
        <Input
          id="register-email"
          name="email"
          type="email"
          autocomplete="email"
          label={t('auth.fields.emailLabel')}
          placeholder={t('auth.fields.emailPlaceholder')}
          description={t('auth.fields.emailRule')}
          value={email()}
          error={emailError()}
          required
          disabled={submitting()}
          onChange={(value) => {
            setEmail(value)
            if (emailError()) setEmailError(undefined)
          }}
          data-testid="register-email"
        />

        <Button
          type="submit"
          variant="primary"
          fullWidth
          loading={submitting()}
          data-testid="register-submit"
        >
          {submitting() ? t('auth.actions.registering') : t('auth.actions.register')}
        </Button>
      </form>

      <OAuthButtons next="/app" disabled={submitting()} onError={setFormError} />

      <p class="m-0 border-t border-border pt-4 text-sm text-text-muted">
        {t('auth.register.hasAccount')}{' '}
        <a
          href="/login"
          class="font-medium text-accent-fg no-underline hover:underline"
          data-testid="login-link"
        >
          {t('auth.register.loginLink')}
        </a>
      </p>
    </AuthLayout>
  )
}
