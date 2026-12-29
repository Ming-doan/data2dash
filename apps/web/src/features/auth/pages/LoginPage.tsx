import { useLocation, useNavigate, useSearchParams } from '@solidjs/router'
import { createMemo, createSignal, Show } from 'solid-js'
import { ApiRequestError, translateApiError } from '../../../api/errors'
import { Button, Input } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { loginWithPassword, savePendingInviteToken } from '../api'
import { AuthAlert } from '../components/AuthAlert'
import { AuthLayout } from '../components/AuthLayout'
import { OAuthButtons } from '../components/OAuthButtons'
import { PasswordInput } from '../components/PasswordInput'
import { useAuth } from '../context'
import { parseHashToken, safeNextPath, validateEmail, validateLoginPassword } from '../validation'

export default function LoginPage() {
  const { t } = useI18n()
  const auth = useAuth()
  const navigate = useNavigate()
  const location = useLocation()
  const [searchParams] = useSearchParams<{ error?: string; next?: string }>()

  const [email, setEmail] = createSignal('')
  const [password, setPassword] = createSignal('')
  const [emailError, setEmailError] = createSignal<string | undefined>()
  const [passwordError, setPasswordError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [submitting, setSubmitting] = createSignal(false)
  const [loggingOut, setLoggingOut] = createSignal(false)
  const [dismissedQueryError, setDismissedQueryError] = createSignal(false)

  const nextPath = createMemo(() => safeNextPath(searchParams.next))
  const inviteHash = createMemo(() => {
    const token = parseHashToken(location.hash)
    if (token) {
      savePendingInviteToken(token)
      return `#token=${encodeURIComponent(token)}`
    }
    return ''
  })
  const afterLoginTarget = createMemo(() => `${nextPath()}${inviteHash()}`)
  const registerHref = createMemo(() => {
    const next = searchParams.next ? `?next=${encodeURIComponent(nextPath())}` : ''
    return `/register${next}${inviteHash()}`
  })

  const queryErrorMessage = createMemo(() => {
    if (dismissedQueryError()) return undefined
    const code = searchParams.error?.trim()
    if (!code) return undefined
    if (code === 'session_expired') {
      return t('auth.login.sessionExpired')
    }
    return translateApiError(
      t,
      new ApiRequestError(400, { code, message_key: `errors.${code}`, details: null }),
    )
  })

  const activeError = () => formError() ?? queryErrorMessage()

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (submitting()) return

    setDismissedQueryError(true)
    setFormError(undefined)

    const trimmedEmail = email().trim()
    const emailIssue = validateEmail(trimmedEmail)
    const nextEmailError =
      emailIssue === 'required'
        ? t('auth.validation.emailRequired')
        : emailIssue === 'invalid'
          ? t('auth.validation.emailInvalid')
          : undefined

    const passwordIssue = validateLoginPassword(password())
    const nextPasswordError =
      passwordIssue === 'required' ? t('auth.validation.passwordRequired') : undefined

    setEmailError(nextEmailError)
    setPasswordError(nextPasswordError)
    if (nextEmailError || nextPasswordError) return

    setSubmitting(true)
    try {
      const account = await loginWithPassword(trimmedEmail, password())
      auth.setAuthenticatedUser(account)
      navigate(afterLoginTarget(), { replace: true })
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

  const handleLogoutCurrent = async () => {
    if (loggingOut()) return
    setLoggingOut(true)
    try {
      await auth.logout()
      if (location.search) {
        navigate('/login', { replace: true })
      }
    } finally {
      setLoggingOut(false)
    }
  }

  return (
    <AuthLayout
      title={t('auth.login.title')}
      subtitle={t('auth.login.subtitle')}
      data-testid="login-page"
    >
      <Show when={auth.user()}>
        {(account) => (
          <div
            class="flex flex-col gap-3 rounded-sm border border-border bg-surface p-3"
            data-testid="login-already-signed-in"
          >
            <p class="m-0 text-sm text-text">
              {t('auth.login.alreadySignedIn', { email: account().email })}
            </p>
            <div class="flex flex-wrap gap-2">
              <Button variant="primary" size="sm" href={afterLoginTarget()}>
                {t('auth.actions.continueApp')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                loading={loggingOut()}
                onClick={() => void handleLogoutCurrent()}
                data-testid="login-current-logout"
              >
                {t('auth.actions.logout')}
              </Button>
            </div>
          </div>
        )}
      </Show>

      <Show when={activeError()}>
        {(message) => <AuthAlert variant="err" message={message()} data-testid="auth-error" />}
      </Show>

      <form novalidate onSubmit={(e) => void handleSubmit(e)} class="flex flex-col gap-4">
        <Input
          id="login-email"
          name="email"
          type="email"
          autocomplete="email"
          label={t('auth.fields.emailLabel')}
          placeholder={t('auth.fields.emailPlaceholder')}
          value={email()}
          error={emailError()}
          required
          disabled={submitting()}
          onChange={(value) => {
            setEmail(value)
            if (emailError()) setEmailError(undefined)
          }}
          data-testid="login-email"
        />

        <div class="flex flex-col gap-1.5">
          <PasswordInput
            id="login-password"
            name="password"
            autocomplete="current-password"
            label={t('auth.fields.passwordLabel')}
            value={password()}
            error={passwordError()}
            required
            disabled={submitting()}
            onChange={(value) => {
              setPassword(value)
              if (passwordError()) setPasswordError(undefined)
            }}
            data-testid="login-password"
          />
          <div class="flex justify-end">
            <a
              href="/forgot-password"
              class="text-xs font-medium text-accent-fg no-underline hover:underline"
              data-testid="forgot-password-link"
            >
              {t('auth.login.forgotLink')}
            </a>
          </div>
        </div>

        <Button
          type="submit"
          variant="primary"
          fullWidth
          loading={submitting()}
          data-testid="login-submit"
        >
          {submitting() ? t('auth.actions.loggingIn') : t('auth.actions.logIn')}
        </Button>
      </form>

      <OAuthButtons
        next={nextPath()}
        disabled={submitting()}
        onError={(message) => {
          setDismissedQueryError(true)
          setFormError(message)
        }}
      />

      <p class="m-0 border-t border-border pt-4 text-sm text-text-muted">
        {t('auth.login.noAccount')}{' '}
        <a
          href={registerHref()}
          class="font-medium text-accent-fg no-underline hover:underline"
          data-testid="register-link"
        >
          {t('auth.login.registerLink')}
        </a>
      </p>
    </AuthLayout>
  )
}
