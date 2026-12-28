import { createSignal, onCleanup, onSettled, Show } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { fetchProviders, type OAuthProvider, startOAuthLogin } from '../api'

export interface OAuthButtonsProps {
  next: string
  disabled?: boolean | undefined
  onError: (message: string) => void
  onRedirect?: ((url: string) => void) | undefined
}

function GoogleIcon() {
  return (
    <svg viewBox="0 0 24 24" class="size-4 shrink-0" fill="currentColor" aria-hidden="true">
      <path d="M21.8 12.2c0-.7-.1-1.4-.2-2H12v3.9h5.5a4.7 4.7 0 0 1-2 3.1v2.6h3.2c1.9-1.8 3.1-4.4 3.1-7.6ZM12 22c2.7 0 5-.9 6.7-2.4l-3.2-2.6c-.9.6-2.1 1-3.5 1-2.7 0-5-1.8-5.8-4.3H2.9v2.7A10 10 0 0 0 12 22ZM6.2 13.7a6 6 0 0 1 0-3.4V7.6H2.9a10 10 0 0 0 0 8.8l3.3-2.7ZM12 6c1.5 0 2.8.5 3.9 1.5l2.9-2.9A10 10 0 0 0 2.9 7.6l3.3 2.7C7 7.8 9.3 6 12 6Z" />
    </svg>
  )
}

function GitHubIcon() {
  return (
    <svg viewBox="0 0 24 24" class="size-4 shrink-0" fill="currentColor" aria-hidden="true">
      <path d="M12 2a10 10 0 0 0-3.2 19.5c.5.1.7-.2.7-.5v-1.8c-2.8.6-3.4-1.2-3.4-1.2-.5-1.1-1.1-1.4-1.1-1.4-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.4 1.1 3 .8.1-.7.4-1.1.7-1.4-2.2-.2-4.6-1.1-4.6-5 0-1.1.4-2 1-2.7-.1-.2-.4-1.3.1-2.7 0 0 .8-.3 2.8 1a9.6 9.6 0 0 1 5 0c1.9-1.3 2.8-1 2.8-1 .5 1.4.2 2.5.1 2.7.7.7 1 1.6 1 2.7 0 3.9-2.4 4.8-4.6 5 .4.3.7.9.7 1.9V21c0 .3.2.6.7.5A10 10 0 0 0 12 2Z" />
    </svg>
  )
}

export function OAuthButtons(props: OAuthButtonsProps) {
  const { t } = useI18n()
  const [providers, setProviders] = createSignal<OAuthProvider[]>([])
  const [starting, setStarting] = createSignal<OAuthProvider | null>(null)

  const controller = new AbortController()
  onCleanup(() => controller.abort())
  onSettled(() => {
    void fetchProviders(controller.signal)
      .then((list) => setProviders(list))
      .catch(() => {
        // Keep email login working if providers cannot be loaded.
      })
  })

  const handleStart = async (provider: OAuthProvider) => {
    if (starting() !== null || props.disabled) return
    setStarting(provider)
    try {
      const url = await startOAuthLogin(provider, props.next)
      if (props.onRedirect) {
        props.onRedirect(url)
      } else {
        window.location.assign(url)
      }
    } catch (err) {
      props.onError(translateApiError(t, err))
      setStarting(null)
    }
  }

  return (
    <Show when={providers().length > 0}>
      <div class="flex flex-col gap-3" data-testid="oauth-section">
        <div class="flex items-center gap-3">
          <div class="h-px flex-1 bg-border" />
          <span class="text-xs font-medium text-text-muted">{t('auth.oauth.divider')}</span>
          <div class="h-px flex-1 bg-border" />
        </div>
        <div class="flex flex-col gap-2">
          <Show when={providers().includes('google')}>
            <Button
              variant="secondary"
              fullWidth
              loading={starting() === 'google'}
              disabled={Boolean(props.disabled) || starting() !== null}
              leadingIcon={<GoogleIcon />}
              onClick={() => void handleStart('google')}
              data-testid="oauth-google"
            >
              {t('auth.oauth.google')}
            </Button>
          </Show>
          <Show when={providers().includes('github')}>
            <Button
              variant="secondary"
              fullWidth
              loading={starting() === 'github'}
              disabled={Boolean(props.disabled) || starting() !== null}
              leadingIcon={<GitHubIcon />}
              onClick={() => void handleStart('github')}
              data-testid="oauth-github"
            >
              {t('auth.oauth.github')}
            </Button>
          </Show>
        </div>
      </div>
    </Show>
  )
}
