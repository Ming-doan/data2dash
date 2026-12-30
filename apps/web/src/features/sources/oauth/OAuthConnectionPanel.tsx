import { createSignal, onCleanup, onSettled, Show, untrack } from 'solid-js'
import IconCheck from '~icons/lucide/check'
import IconCloud from '~icons/lucide/cloud'
import { translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import {
  type Envelope,
  getSourceOAuthConfig,
  type SourceOAuthConfig,
  startSourceOAuth,
} from '../api'
import { pickGoogleSpreadsheet } from './googlePicker'
import { consumeStoredOAuthResult, openOAuthWindow, type SourceOAuthResult } from './sourceOAuth'

export function OAuthConnectionPanel(props: {
  projectId: string
  kind: string
  provider: string
  needsPicker: boolean
  reconnectSourceId?: string | undefined
  spreadsheetId: string
  pickedName: string | undefined
  hasEnvelope: boolean
  pickerToken: string | undefined
  onAuthorized: (result: { envelope: Envelope; pickerToken?: string | undefined }) => void
  onPicked: (sheet: { id: string; name: string }) => void
}) {
  const { t } = useI18n()
  const projectId = untrack(() => props.projectId)
  const provider = untrack(() => props.provider)
  const kind = untrack(() => props.kind)

  const [config, setConfig] = createSignal<SourceOAuthConfig>()
  const [authorizing, setAuthorizing] = createSignal(false)
  const [picking, setPicking] = createSignal(false)
  const [error, setError] = createSignal<string>()
  let cancelOAuth: (() => void) | undefined

  onCleanup(() => cancelOAuth?.())
  onSettled(() => {
    void getSourceOAuthConfig(projectId, provider).then(setConfig, () => undefined)
  })

  const handleOAuthResult = (result: SourceOAuthResult) => {
    setAuthorizing(false)
    if (result.error) {
      setError(translateApiError(t, { code: result.error, message_key: `errors.${result.error}` }))
      return
    }
    if (!result.sealedSecret) {
      setError(t('errors.oauth_failed'))
      return
    }
    setError(undefined)
    props.onAuthorized({
      envelope: result.sealedSecret,
      pickerToken: result.pickerToken,
    })
  }

  // Consume same-tab OAuth redirect result if the popup fell back to full-page navigation.
  const stored = consumeStoredOAuthResult(projectId, kind, props.reconnectSourceId)
  if (stored) {
    handleOAuthResult(stored)
  }

  const startConnect = async () => {
    setError(undefined)
    setAuthorizing(true)
    try {
      const next = `${window.location.pathname}${window.location.search}`
      const { url } = await startSourceOAuth(projectId, provider, {
        kind,
        source_id: props.reconnectSourceId ?? null,
        picker: props.needsPicker,
        next,
      })
      cancelOAuth?.()
      cancelOAuth = openOAuthWindow(url, handleOAuthResult, () => {
        setAuthorizing(false)
      })
    } catch (failure) {
      setAuthorizing(false)
      setError(translateApiError(t, failure))
    }
  }

  const openPicker = async () => {
    const cfg = config()
    const token = props.pickerToken
    if (!cfg?.picker_key || !token) return
    setError(undefined)
    setPicking(true)
    try {
      const picked = await pickGoogleSpreadsheet({
        pickerKey: cfg.picker_key,
        accessToken: token,
        appId: cfg.app_id,
      })
      if (picked) {
        props.onPicked(picked)
      }
    } catch {
      setError(t('sources.oauth.pickerFailed'))
    } finally {
      setPicking(false)
    }
  }

  return (
    <div
      class="flex min-w-0 flex-col gap-4 rounded-sm border border-border p-4"
      data-testid="oauth-panel"
    >
      <Show when={config()?.configured === false}>
        <p role="alert" class="m-0 text-sm text-status-err">
          {t('sources.oauth.notConfigured')}
        </p>
      </Show>

      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex min-w-0 flex-col gap-1">
          <span class="text-sm font-semibold text-text">{t('sources.oauth.accountTitle')}</span>
          <span class="text-xs text-text-muted">{t('sources.oauth.googleScopeNote')}</span>
        </div>
        <div class="flex items-center gap-2">
          <Show when={props.hasEnvelope}>
            <span
              class="inline-flex items-center gap-1 text-xs font-medium text-status-ok"
              data-testid="oauth-connected"
            >
              <IconCheck class="size-3.5" aria-hidden="true" />
              {t('sources.oauth.connected')}
            </span>
          </Show>
          <Button
            variant={props.hasEnvelope ? 'secondary' : 'primary'}
            size="sm"
            loading={authorizing()}
            disabled={config()?.configured === false}
            onClick={() => void startConnect()}
            leadingIcon={<IconCloud class="size-3.5" aria-hidden="true" />}
            data-testid="oauth-connect"
          >
            {props.hasEnvelope ? t('sources.oauth.reconnect') : t('sources.oauth.connectGoogle')}
          </Button>
        </div>
      </div>

      <Show when={props.needsPicker && props.hasEnvelope}>
        <div class="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-3">
          <div class="min-w-0 flex-1">
            <p class="m-0 text-sm font-medium text-text">{t('sources.oauth.sheetTitle')}</p>
            <Show
              when={props.spreadsheetId}
              fallback={
                <p class="m-0 text-xs text-text-muted">{t('sources.oauth.sheetPlaceholder')}</p>
              }
            >
              <p class="m-0 break-all text-xs text-text" data-testid="picked-sheet">
                {props.pickedName
                  ? `${props.pickedName} (${props.spreadsheetId})`
                  : props.spreadsheetId}
              </p>
            </Show>
          </div>
          <Button
            variant={props.spreadsheetId ? 'secondary' : 'primary'}
            size="sm"
            loading={picking()}
            disabled={!props.pickerToken || !config()?.picker_key}
            onClick={() => void openPicker()}
            data-testid="open-google-picker"
          >
            {props.spreadsheetId ? t('sources.oauth.changeSheet') : t('sources.oauth.chooseSheet')}
          </Button>
        </div>
      </Show>

      <Show when={error()}>
        {(message) => (
          <p role="alert" class="m-0 text-sm text-status-err" data-testid="oauth-error">
            {message()}
          </p>
        )}
      </Show>
    </div>
  )
}
