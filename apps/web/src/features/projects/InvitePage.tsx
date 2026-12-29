import { useLocation, useNavigate } from '@solidjs/router'
import { createEffect, createMemo, createSignal, Show } from 'solid-js'
import IconFolderPlus from '~icons/lucide/folder-plus'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, EmptyState, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import {
  clearPendingInviteToken,
  readPendingInviteToken,
  savePendingInviteToken,
} from '../auth/api'
import { AuthAlert } from '../auth/components/AuthAlert'
import { useAuth } from '../auth/context'
import { parseHashToken } from '../auth/validation'
import { acceptInvitation } from './api'
import { notifyProjectsChanged } from './projectEvents'

export default function InvitePage() {
  const { t } = useI18n()
  const auth = useAuth()
  const location = useLocation()
  const navigate = useNavigate()

  const token = createMemo(() => {
    const fromHash = parseHashToken(location.hash)
    if (fromHash) {
      savePendingInviteToken(fromHash)
      return fromHash
    }
    const stored = readPendingInviteToken()
    if (stored && typeof window !== 'undefined') {
      window.history.replaceState(null, '', `/invite#token=${encodeURIComponent(stored)}`)
    }
    return stored
  })

  const [accepting, setAccepting] = createSignal(false)
  const [errorCode, setErrorCode] = createSignal<string | null>(null)
  const [errorMessage, setErrorMessage] = createSignal<string | null>(null)
  const [switchingAccount, setSwitchingAccount] = createSignal(false)
  let attemptedToken: string | null = null

  const runAccept = async (inviteToken: string) => {
    if (accepting()) return
    setAccepting(true)
    setErrorCode(null)
    setErrorMessage(null)
    try {
      const accepted = await acceptInvitation(inviteToken)
      clearPendingInviteToken()
      notifyProjectsChanged()
      navigate(`/projects/${accepted.project_id}`, { replace: true })
    } catch (err) {
      if (err instanceof ApiRequestError) {
        setErrorCode(err.code)
        if (err.code === 'link_invalid') {
          clearPendingInviteToken()
        }
      } else {
        setErrorCode('unknown')
      }
      setErrorMessage(translateApiError(t, err))
    } finally {
      setAccepting(false)
    }
  }

  createEffect(
    () => ({
      checked: auth.checked(),
      user: auth.user(),
      inviteToken: token(),
    }),
    ({ checked, user, inviteToken }) => {
      if (!checked || !user || !inviteToken) return
      if (attemptedToken === inviteToken) return
      attemptedToken = inviteToken
      void runAccept(inviteToken)
    },
  )

  const authHash = () => {
    const current = token()
    return current ? `#token=${encodeURIComponent(current)}` : ''
  }

  const loginHref = () => `/login?next=${encodeURIComponent('/invite')}${authHash()}`
  const registerHref = () => `/register?next=${encodeURIComponent('/invite')}${authHash()}`

  const handleSwitchAccount = async () => {
    if (switchingAccount()) return
    const current = token()
    setSwitchingAccount(true)
    try {
      await auth.logout()
      if (current) {
        savePendingInviteToken(current)
      }
      navigate(loginHref(), { replace: true })
    } finally {
      setSwitchingAccount(false)
    }
  }

  return (
    <section class="mx-auto my-8 max-w-lg border border-border bg-bg p-6" data-testid="invite-page">
      <Show
        when={token()}
        fallback={
          <EmptyState
            icon={<IconFolderPlus class="size-4" aria-hidden="true" />}
            title={t('projects.invite.missingTitle')}
            description={t('projects.invite.missingBody')}
            action={
              <Button variant="primary" size="sm" href="/app">
                {t('projects.detail.back')}
              </Button>
            }
          />
        }
      >
        {(inviteToken) => (
          <Show
            when={auth.checked()}
            fallback={
              <div class="flex flex-col gap-3" data-testid="invite-loading">
                <Skeleton variant="text" lines={3} />
              </div>
            }
          >
            <Show
              when={auth.user()}
              fallback={
                <div class="flex flex-col gap-4" data-testid="invite-guest">
                  <div>
                    <h1 class="m-0 text-lg font-bold tracking-tight text-text">
                      {t('projects.invite.title')}
                    </h1>
                    <p class="m-0 mt-1 text-sm text-text-muted">
                      {t('projects.invite.guestSubtitle')}
                    </p>
                  </div>
                  <div class="flex flex-wrap gap-2">
                    <Button
                      variant="primary"
                      size="sm"
                      href={loginHref()}
                      data-testid="invite-login"
                    >
                      {t('auth.actions.logIn')}
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      href={registerHref()}
                      data-testid="invite-register"
                    >
                      {t('auth.actions.register')}
                    </Button>
                  </div>
                </div>
              }
            >
              {(account) => (
                <div class="flex flex-col gap-4" data-testid="invite-authenticated">
                  <div>
                    <h1 class="m-0 text-lg font-bold tracking-tight text-text">
                      {t('projects.invite.title')}
                    </h1>
                    <p class="m-0 mt-1 text-sm text-text-muted">
                      {accepting()
                        ? t('projects.invite.joining')
                        : t('projects.invite.signedInAs', { email: account().email })}
                    </p>
                  </div>

                  <Show when={accepting()}>
                    <Skeleton variant="text" lines={2} />
                  </Show>

                  <Show when={errorMessage()}>
                    {(message) => (
                      <AuthAlert variant="err" message={message()} data-testid="invite-error" />
                    )}
                  </Show>

                  <Show when={errorCode() === 'invitation_email_mismatch'}>
                    <div class="flex flex-wrap gap-2">
                      <Button
                        variant="primary"
                        size="sm"
                        loading={switchingAccount()}
                        onClick={() => void handleSwitchAccount()}
                        data-testid="invite-switch-account"
                      >
                        {t('projects.invite.switchAccount')}
                      </Button>
                      <Button variant="secondary" size="sm" href="/app">
                        {t('projects.detail.back')}
                      </Button>
                    </div>
                  </Show>

                  <Show when={errorCode() && errorCode() !== 'invitation_email_mismatch'}>
                    <div class="flex flex-wrap gap-2">
                      <Show when={errorCode() !== 'link_invalid'}>
                        <Button
                          variant="primary"
                          size="sm"
                          loading={accepting()}
                          onClick={() => void runAccept(inviteToken())}
                          data-testid="invite-retry"
                        >
                          {t('projects.retry')}
                        </Button>
                      </Show>
                      <Button variant="secondary" size="sm" href="/app">
                        {t('projects.detail.back')}
                      </Button>
                    </div>
                  </Show>
                </div>
              )}
            </Show>
          </Show>
        )}
      </Show>
    </section>
  )
}
