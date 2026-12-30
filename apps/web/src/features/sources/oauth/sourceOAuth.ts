import type { Envelope } from '../api'

export interface SourceOAuthResult {
  type: 'd2d_source_oauth'
  provider: string
  projectId: string
  kind: string
  sourceId?: string | undefined
  next?: string | undefined
  sealedSecret?: Envelope | undefined
  pickerToken?: string | undefined
  error?: string | undefined
}

const STORAGE_KEY = 'd2d_source_oauth_result'
const MAX_PATH_BYTES = 200

export function safeNextPath(raw: string | null | undefined): string | undefined {
  if (!raw) return undefined
  if (
    !raw.startsWith('/') ||
    raw.startsWith('//') ||
    raw.includes('\\') ||
    raw.length > MAX_PATH_BYTES
  ) {
    return undefined
  }
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i)
    if (code < 0x21 || code > 0x7e) return undefined
  }
  return raw
}

export function isPickerPath(path: string): boolean {
  return /^\/projects\/[^/?#]+\/sources\/new(?:\?|$)/.test(path)
}

export const documentNav = {
  replace: (url: string) => window.location.replace(url),
}

export function completeCallbackNavigation(
  target: string,
  spaNavigate: (path: string, options?: { replace?: boolean }) => void,
): void {
  if (isPickerPath(target)) {
    documentNav.replace(target)
    return
  }
  spaNavigate(target, { replace: true })
}

export function parseOAuthHash(hash: string): SourceOAuthResult | undefined {
  const raw = hash.startsWith('#') ? hash.slice(1) : hash
  if (!raw) return undefined
  const params = new URLSearchParams(raw)
  const provider = params.get('provider')
  const projectId = params.get('project_id')
  const kind = params.get('kind')
  if (!provider || !projectId || !kind) return undefined

  const sealedRaw = params.get('sealed_secret')
  let sealedSecret: Envelope | undefined
  if (sealedRaw) {
    try {
      sealedSecret = JSON.parse(sealedRaw) as Envelope
    } catch {
      return undefined
    }
  }

  return {
    type: 'd2d_source_oauth',
    provider,
    projectId,
    kind,
    sourceId: params.get('source_id') || undefined,
    next: safeNextPath(params.get('next')),
    sealedSecret,
    pickerToken: params.get('picker_token') || undefined,
    error: params.get('error') || undefined,
  }
}

export function storeOAuthResult(result: SourceOAuthResult): void {
  try {
    window.sessionStorage.setItem(STORAGE_KEY, JSON.stringify(result))
  } catch {
    // Ignore storage quota or privacy-mode failures.
  }
}

export function consumeStoredOAuthResult(
  projectId: string,
  kind: string,
  sourceId?: string,
): SourceOAuthResult | undefined {
  try {
    const raw = window.sessionStorage.getItem(STORAGE_KEY)
    if (!raw) return undefined
    const parsed = JSON.parse(raw) as SourceOAuthResult
    if (
      parsed.type !== 'd2d_source_oauth' ||
      parsed.projectId !== projectId ||
      parsed.kind !== kind ||
      (sourceId !== undefined && parsed.sourceId !== sourceId)
    ) {
      return undefined
    }
    window.sessionStorage.removeItem(STORAGE_KEY)
    return parsed
  } catch {
    window.sessionStorage.removeItem(STORAGE_KEY)
    return undefined
  }
}

/**
 * Opens an OAuth popup window and listens for the callback message from the same origin.
 * Falls back to full-tab navigation if popups are blocked. Returns a cleanup function.
 */
export function openOAuthWindow(
  url: string,
  onResult: (result: SourceOAuthResult) => void,
  onClosedWithoutResult?: () => void,
): () => void {
  let settled = false
  const finish = (result: SourceOAuthResult) => {
    if (settled) return
    settled = true
    cleanup()
    onResult(result)
  }

  const onMessage = (event: MessageEvent) => {
    if (event.origin !== window.location.origin) return
    const data = event.data as SourceOAuthResult | undefined
    if (data?.type !== 'd2d_source_oauth') return
    finish(data)
  }

  window.addEventListener('message', onMessage)
  const popup = window.open(url, 'd2d-source-oauth', 'popup,width=600,height=700')
  if (!popup) {
    window.removeEventListener('message', onMessage)
    window.location.assign(url)
    return () => undefined
  }

  const pollTimer = window.setInterval(() => {
    if (popup.closed && !settled) {
      settled = true
      cleanup()
      onClosedWithoutResult?.()
    }
  }, 400)

  const cleanup = () => {
    window.removeEventListener('message', onMessage)
    window.clearInterval(pollTimer)
  }

  return cleanup
}
