import { useLocation, useNavigate } from '@solidjs/router'
import { createMemo, createSignal, Show } from 'solid-js'
import { ApiRequestError, translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { type Account, clearPendingEmail, readPendingInviteToken, verifyEmail } from '../api'
import { AuthAlert } from '../components/AuthAlert'
import { AuthLayout } from '../components/AuthLayout'
import { PasswordInput } from '../components/PasswordInput'
import { useAuth } from '../context'
import { parseHashToken, validateNewPassword, validatePasswordConfirmation } from '../validation'

export default function VerifyPage() {
  const { t } = useI18n()
  const auth = useAuth()
  const location = useLocation()
  const navigate = useNavigate()

  const token = createMemo(() => parseHashToken(location.hash))
  const [password, setPassword] = createSignal('')
  const [confirmPassword, setConfirmPassword] = createSignal('')
  const [passwordError, setPasswordError] = createSignal<string | undefined>()
  const [confirmError, setConfirmError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [linkExpired, setLinkExpired] = createSignal(false)
  const [submitting, setSubmitting] = createSignal(false)
  const [loggingOut, setLoggingOut] = createSignal(false)
  const [verifiedAccount, setVerifiedAccount] = createSignal<Account | null>(null)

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
      const account = await verifyEmail(currentToken, password())
      clearPendingEmail()
      auth.setAuthenticatedUser(account)
      if (typeof window !== 'undefined') {
        window.history.replaceState(null, '', '/verify')
      }
      setVerifiedAccount(account)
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

  const continueHref = () => {
    const inviteToken = readPendingInviteToken()
    return inviteToken ? `/invite#token=${encodeURIComponent(inviteToken)}` : '/app'
  }
  const handleLogout = async () => {
    if (loggingOut()) return
    setLoggingOut(true)
    try {
      await auth.logout()
      navigate('/login', { replace: true })
    } finally {
      setLoggingOut(false)
    }
  }

  const title = () => {
    if (verifiedAccount()) return t('auth.verify.successTitle')
    if (!token()) return t('auth.verify.missingTokenTitle')
    return t('auth.verify.title')
  }

  const subtitle = () => {
    const account = verifiedAccount()
    if (account) return t('auth.verify.successBody', { email: account.email })
    if (!token()) return t('auth.verify.missingTokenBody')
    return t('auth.verify.subtitle')
  }

  return (
    <AuthLayout title={title()} subtitle={subtitle()} data-testid="verify-page">
      <Show when={verifiedAccount()}>
        {(account) => (
          <div class="flex flex-col gap-4" data-testid="verify-signed-in">
            <AuthAlert
              variant="ok"
              message={t('auth.verify.successBody', { email: account().email })}
              data-testid="verify-success"
            />
            <div class="flex flex-col gap-1.5 rounded-sm border border-border bg-surface p-4">
              <span class="text-2xs font-semibold uppercase tracking-wider text-text-muted">
                {t('auth.account.signedInAs')}
              </span>
              <span
                class="font-mono text-sm font-semibold text-text break-all"
                data-testid="verified-email"
              >
                {account().email}
              </span>
              <p class="m-0 pt-1 text-xs text-text-muted">{t('auth.verify.notYouHint')}</p>
            </div>
            <div class="flex flex-col gap-2.5">
              <Button
                variant="primary"
                fullWidth
                href={continueHref()}
                data-testid="verify-continue"
              >
                {t('auth.actions.continueApp')}
              </Button>
              <Button
                variant="secondary"
                fullWidth
                loading={loggingOut()}
                onClick={() => void handleLogout()}
                data-testid="verify-logout"
              >
                {t('auth.actions.logout')}
              </Button>
            </div>
          </div>
        )}
      </Show>

      <Show when={!verifiedAccount() && !token()}>
        <div class="flex flex-col gap-3" data-testid="verify-missing-token">
          <AuthAlert variant="err" message={t('auth.verify.missingTokenBody')} />
          <Button variant="primary" fullWidth href="/register">
            {t('auth.verify.requestNew')}
          </Button>
          <Button variant="secondary" fullWidth href="/login">
            {t('auth.actions.backToLogin')}
          </Button>
        </div>
      </Show>

      <Show when={!verifiedAccount() && token()}>
        <Show when={formError()}>
          {(message) => <AuthAlert variant="err" message={message()} data-testid="auth-error" />}
        </Show>

        <Show when={linkExpired()}>
          <Button variant="secondary" fullWidth href="/register" data-testid="verify-request-new">
            {t('auth.verify.requestNew')}
          </Button>
        </Show>

        <form novalidate onSubmit={(e) => void handleSubmit(e)} class="flex flex-col gap-4">
          <PasswordInput
            id="verify-password"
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
            data-testid="verify-password"
          />

          <PasswordInput
            id="verify-confirm-password"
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
            data-testid="verify-confirm-password"
          />

          <Button
            type="submit"
            variant="primary"
            fullWidth
            loading={submitting()}
            data-testid="verify-submit"
          >
            {submitting() ? t('auth.actions.verifying') : t('auth.actions.verify')}
          </Button>
        </form>
      </Show>
    </AuthLayout>
  )
}
