import { createMemo, createSignal, For, Show } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { Badge, Button, Dialog, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import {
  type LoginMethods,
  type OAuthProvider,
  startOAuthLink,
  unlinkOAuthProvider,
} from '../auth/api'
import { AuthAlert } from '../auth/components/AuthAlert'
import { PasswordInput } from '../auth/components/PasswordInput'

export interface LinkedLoginsSectionProps {
  methods: LoginMethods | null
  providers: OAuthProvider[]
  nextPath: string
  oauthError?: string | undefined
  onChanged: () => void
}

type PendingAction =
  { kind: 'link'; provider: OAuthProvider } | { kind: 'unlink'; provider: OAuthProvider }

const CONFIRM_FORM_ID = 'oauth-link-confirm-form'

export function LinkedLoginsSection(props: LinkedLoginsSectionProps) {
  const { t } = useI18n()
  const [pending, setPending] = createSignal<PendingAction | null>(null)
  const [password, setPassword] = createSignal('')
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>()
  const [dialogError, setDialogError] = createSignal<string | undefined>()

  const providerLabel = (provider: OAuthProvider) =>
    provider === 'google'
      ? t('settings.personal.providerGoogle')
      : t('settings.personal.providerGithub')

  const linkedSet = createMemo(
    () => new Set((props.methods?.identities ?? []).map((item) => item.provider)),
  )

  const visibleProviders = createMemo((): OAuthProvider[] => {
    const ordered: OAuthProvider[] = ['google', 'github']
    const available = new Set<OAuthProvider>([...props.providers, ...linkedSet()])
    return ordered.filter((p) => available.has(p))
  })

  const isOnlyMethod = (provider: OAuthProvider) => {
    const methods = props.methods
    if (!methods) return false
    return !methods.password && methods.identities.length <= 1 && linkedSet().has(provider)
  }

  const executeLink = async (provider: OAuthProvider, pwd?: string) => {
    setSubmitting(true)
    setError(undefined)
    setDialogError(undefined)
    try {
      const url = await startOAuthLink(provider, {
        next: props.nextPath,
        ...(pwd !== undefined ? { password: pwd } : {}),
      })
      window.location.assign(url)
    } catch (err) {
      const message = translateApiError(t, err)
      if (pending()) setDialogError(message)
      else setError(message)
      setSubmitting(false)
    }
  }

  const executeUnlink = async (provider: OAuthProvider, pwd?: string) => {
    setSubmitting(true)
    setError(undefined)
    setDialogError(undefined)
    try {
      await unlinkOAuthProvider(provider, pwd !== undefined ? { password: pwd } : {})
      setPending(null)
      setPassword('')
      props.onChanged()
      showToast({ title: t('settings.personal.unlinkSuccessToast'), variant: 'ok' })
    } catch (err) {
      setDialogError(translateApiError(t, err))
    } finally {
      setSubmitting(false)
    }
  }

  const handleLinkClick = (provider: OAuthProvider) => {
    setError(undefined)
    if (props.methods?.password) {
      setPassword('')
      setDialogError(undefined)
      setPending({ kind: 'link', provider })
    } else {
      void executeLink(provider)
    }
  }

  const handleUnlinkClick = (provider: OAuthProvider) => {
    setError(undefined)
    setPassword('')
    setDialogError(undefined)
    setPending({ kind: 'unlink', provider })
  }

  const handleDialogSubmit = (event: SubmitEvent) => {
    event.preventDefault()
    const action = pending()
    if (!action || submitting()) return
    const needsPassword = Boolean(props.methods?.password)
    const pwd = needsPassword ? password() : undefined
    if (action.kind === 'link') {
      void executeLink(action.provider, pwd)
    } else {
      void executeUnlink(action.provider, pwd)
    }
  }

  const activeError = () => error() ?? props.oauthError

  return (
    <div class="p-4" data-testid="settings-linked-logins">
      <h3 class="m-0 text-base font-semibold text-text">{t('settings.personal.linkedTitle')}</h3>
      <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.personal.linkedDescription')}</p>

      <Show when={activeError()}>
        {(message) => (
          <div class="mt-4 max-w-lg">
            <AuthAlert variant="err" message={message()} data-testid="linked-logins-error" />
          </div>
        )}
      </Show>

      <div class="mt-4 max-w-lg divide-y divide-border rounded-sm border border-border">
        <div class="flex flex-wrap items-center justify-between gap-3 px-3 py-2.5">
          <div class="min-w-0">
            <div class="text-sm font-medium text-text">
              {t('settings.personal.passwordMethodLabel')}
            </div>
            <Show when={props.methods && !props.methods.password}>
              <p class="m-0 mt-0.5 text-xs text-text-muted">
                {t('settings.personal.passwordMissingHint')}
              </p>
            </Show>
          </div>
          <Badge variant={props.methods?.password ? 'ok' : 'neutral'}>
            {props.methods?.password
              ? t('settings.personal.passwordConfigured')
              : t('settings.personal.passwordMissing')}
          </Badge>
        </div>

        <Show
          when={visibleProviders().length > 0}
          fallback={
            <div class="px-3 py-2.5 text-xs text-text-muted">
              {t('settings.personal.noProviders')}
            </div>
          }
        >
          <For each={visibleProviders()}>
            {(provider) => {
              const connected = () => linkedSet().has(provider)
              const configured = () => props.providers.includes(provider)
              const canUnlink = () => connected() && !isOnlyMethod(provider)

              return (
                <div
                  class="flex flex-wrap items-center justify-between gap-3 px-3 py-2.5"
                  data-testid={`linked-provider-${provider}`}
                >
                  <div class="flex items-center gap-2">
                    <span class="text-sm font-medium text-text">{providerLabel(provider)}</span>
                    <Badge variant={connected() ? 'ok' : 'neutral'}>
                      {connected()
                        ? t('settings.personal.connected')
                        : t('settings.personal.notConnected')}
                    </Badge>
                  </div>
                  <Show
                    when={connected()}
                    fallback={
                      <Show when={configured()}>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={submitting()}
                          onClick={() => handleLinkClick(provider)}
                          data-testid={`link-provider-${provider}`}
                        >
                          {t('settings.personal.linkAction')}
                        </Button>
                      </Show>
                    }
                  >
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={!canUnlink() || submitting()}
                      onClick={() => handleUnlinkClick(provider)}
                      data-testid={`unlink-provider-${provider}`}
                    >
                      {t('settings.personal.unlinkAction')}
                    </Button>
                  </Show>
                </div>
              )
            }}
          </For>
        </Show>
      </div>

      <Dialog
        open={pending() !== null}
        onOpenChange={(open) => {
          if (!open && !submitting()) setPending(null)
        }}
        title={
          props.methods?.password
            ? t('settings.personal.confirmPasswordTitle')
            : t('settings.personal.confirmUnlinkNoPasswordTitle')
        }
        description={(() => {
          const action = pending()
          if (!action) return undefined
          const label = providerLabel(action.provider)
          if (!props.methods?.password) {
            return t('settings.personal.confirmUnlinkNoPasswordDescription', { provider: label })
          }
          return action.kind === 'link'
            ? t('settings.personal.confirmLinkDescription', { provider: label })
            : t('settings.personal.confirmUnlinkDescription', { provider: label })
        })()}
        size="sm"
        data-testid="oauth-confirm-dialog"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => setPending(null)}
              disabled={submitting()}
            >
              {t('settings.personal.cancelAction')}
            </Button>
            <Button
              type="submit"
              form={CONFIRM_FORM_ID}
              variant={pending()?.kind === 'unlink' ? 'danger' : 'primary'}
              size="sm"
              disabled={Boolean(props.methods?.password) && password().length === 0}
              loading={submitting()}
              data-testid="oauth-confirm-submit"
            >
              {t('settings.personal.confirmAction')}
            </Button>
          </>
        }
      >
        <form id={CONFIRM_FORM_ID} class="flex flex-col gap-3" onSubmit={handleDialogSubmit}>
          <Show when={dialogError()}>
            {(message) => <AuthAlert variant="err" message={message()} />}
          </Show>
          <Show when={props.methods?.password}>
            <PasswordInput
              id="oauth-confirm-password"
              name="current-password"
              autocomplete="current-password"
              label={t('settings.personal.deletePasswordLabel')}
              value={password()}
              onChange={(next) => {
                setPassword(next)
                if (dialogError()) setDialogError(undefined)
              }}
              required
              disabled={submitting()}
              data-testid="oauth-confirm-password"
            />
          </Show>
        </form>
      </Dialog>
    </div>
  )
}
