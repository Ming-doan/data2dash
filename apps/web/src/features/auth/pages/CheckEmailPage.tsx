import { useLocation, useSearchParams } from '@solidjs/router'
import { createMemo, createSignal, Show } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { readPendingEmail, resendConfirmation, savePendingInviteToken } from '../api'
import { AuthAlert } from '../components/AuthAlert'
import { AuthLayout } from '../components/AuthLayout'
import { parseHashToken } from '../validation'

export default function CheckEmailPage() {
  const { t, locale } = useI18n()
  const location = useLocation()
  const [searchParams] = useSearchParams<{ type?: string }>()

  const inviteHash = createMemo(() => {
    const token = parseHashToken(location.hash)
    if (token) {
      savePendingInviteToken(token)
      return `#token=${encodeURIComponent(token)}`
    }
    return ''
  })
  const loginHref = createMemo(() =>
    inviteHash() ? `/login?next=${encodeURIComponent('/invite')}${inviteHash()}` : '/login',
  )

  const mode = createMemo(() => (searchParams.type === 'reset' ? 'reset' : 'register'))
  const pendingEmail = createMemo(() => {
    const saved = readPendingEmail()
    if (!saved || saved.mode !== mode()) return undefined
    return saved.email
  })

  const [resending, setResending] = createSignal(false)
  const [resent, setResent] = createSignal(false)
  const [resendError, setResendError] = createSignal<string | undefined>()

  const handleResend = async () => {
    const email = pendingEmail()
    if (!email || resending()) return
    setResending(true)
    setResendError(undefined)
    setResent(false)
    try {
      await resendConfirmation(email, locale())
      setResent(true)
    } catch (err) {
      setResendError(translateApiError(t, err))
    } finally {
      setResending(false)
    }
  }

  const title = () =>
    mode() === 'reset' ? t('auth.checkEmail.resetTitle') : t('auth.checkEmail.registerTitle')

  const body = () => {
    const email = pendingEmail()
    if (mode() === 'reset') {
      return email
        ? t('auth.checkEmail.resetBody', { email })
        : t('auth.checkEmail.resetBodyGeneric')
    }
    return email
      ? t('auth.checkEmail.registerBody', { email })
      : t('auth.checkEmail.registerBodyGeneric')
  }

  return (
    <AuthLayout title={title()} subtitle={body()} data-testid="check-email-page">
      <Show when={mode() === 'register'}>
        <p class="m-0 rounded-sm border border-border bg-surface p-3 text-sm text-text-muted">
          {t('auth.checkEmail.registerHint')}
        </p>
      </Show>

      <Show when={resent()}>
        <AuthAlert
          variant="ok"
          message={t('auth.checkEmail.resendSuccess')}
          data-testid="check-email-resent"
        />
      </Show>

      <Show when={resendError()}>
        {(message) => <AuthAlert variant="err" message={message()} data-testid="auth-error" />}
      </Show>

      <div class="flex flex-col gap-2.5">
        <Show when={mode() === 'register' && pendingEmail()}>
          <Button
            variant="secondary"
            fullWidth
            loading={resending()}
            onClick={() => void handleResend()}
            data-testid="resend-button"
          >
            {resending() ? t('auth.actions.resending') : t('auth.actions.resend')}
          </Button>
        </Show>

        <Show when={mode() === 'reset'}>
          <Button variant="secondary" fullWidth href="/forgot-password">
            {t('auth.checkEmail.tryAnother')}
          </Button>
        </Show>

        <Button variant="primary" fullWidth href={loginHref()} data-testid="check-email-login-link">
          {t('auth.actions.backToLogin')}
        </Button>
      </div>
    </AuthLayout>
  )
}
