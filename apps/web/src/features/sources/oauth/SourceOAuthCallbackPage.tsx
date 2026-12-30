import { useNavigate } from '@solidjs/router'
import { onSettled } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import {
  completeCallbackNavigation,
  parseOAuthHash,
  safeNextPath,
  storeOAuthResult,
} from './sourceOAuth'

/**
 * Receives OAuth tokens in the URL fragment (`#...`), wipes the fragment from browser history,
 * and hands the sealed envelope + Picker token back to the opener window or `sessionStorage`.
 */
export default function SourceOAuthCallbackPage() {
  const { t } = useI18n()
  const navigate = useNavigate()

  onSettled(() => {
    const rawHash = window.location.hash
    window.history.replaceState(null, '', window.location.pathname + window.location.search)
    const parsed = parseOAuthHash(rawHash)
    if (!parsed) {
      navigate('/', { replace: true })
      return
    }
    const opener = window.opener as Window | null
    if (opener && opener !== window) {
      opener.postMessage(parsed, window.location.origin)
      window.close()
      return
    }
    storeOAuthResult(parsed)
    const target = safeNextPath(parsed.next) ?? `/projects/${parsed.projectId}/sources`
    completeCallbackNavigation(target, navigate)
  })

  return (
    <div class="mx-auto max-w-md p-6 text-sm text-text" data-testid="source-oauth-callback">
      <p class="m-0">{t('sources.oauth.completing')}</p>
    </div>
  )
}
