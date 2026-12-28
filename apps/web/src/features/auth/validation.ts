export type EmailValidationError = 'required' | 'invalid'
export type NewPasswordValidationError = 'required' | 'too_short' | 'too_long'
export type ConfirmPasswordValidationError = 'required' | 'mismatch'

const LOCAL_MAX_BYTES = 64
const EMAIL_MAX_BYTES = 254
const PASSWORD_MIN_CHARS = 10
const PASSWORD_MAX_CHARS = 256
const LOCAL_PART_RE = /^[A-Za-z0-9!#$%&'*+\-/=?^_`{|}~]+$/

function hasWhitespaceOrControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x20 || code === 0x7f || /\s/.test(value[i] ?? '')) {
      return true
    }
  }
  return false
}

/**
 * Validates an email address with the same rules as the server:
 * ASCII-only local part before `@`, international domain names allowed.
 */
export function validateEmail(raw: string): EmailValidationError | null {
  const email = raw.trim()
  if (email.length === 0) return 'required'
  if (email.length > EMAIL_MAX_BYTES) return 'invalid'

  const at = email.lastIndexOf('@')
  if (at <= 0 || at === email.length - 1) return 'invalid'

  const local = email.slice(0, at)
  const domain = email.slice(at + 1)

  if (local.length > LOCAL_MAX_BYTES) return 'invalid'
  const localParts = local.split('.')
  if (localParts.some((part) => part.length === 0 || !LOCAL_PART_RE.test(part))) {
    return 'invalid'
  }

  if (
    domain.length === 0 ||
    hasWhitespaceOrControl(domain) ||
    domain.includes('@') ||
    domain.includes('[') ||
    domain.includes(']') ||
    domain.startsWith('.') ||
    domain.endsWith('.') ||
    domain.includes('..')
  ) {
    return 'invalid'
  }

  try {
    const parsed = new URL(`https://${domain}`)
    if (!parsed.hostname?.includes('.')) {
      return 'invalid'
    }
  } catch {
    return 'invalid'
  }

  return null
}

export function validateLoginPassword(raw: string): 'required' | null {
  return raw.length === 0 ? 'required' : null
}

export function validateNewPassword(raw: string): NewPasswordValidationError | null {
  if (raw.length === 0) return 'required'
  const normalized = raw.normalize('NFC')
  const charCount = [...normalized].length
  if (charCount < PASSWORD_MIN_CHARS) return 'too_short'
  if (charCount > PASSWORD_MAX_CHARS) return 'too_long'
  return null
}

export function validatePasswordConfirmation(
  password: string,
  confirm: string,
): ConfirmPasswordValidationError | null {
  if (confirm.length === 0) return 'required'
  if (password.normalize('NFC') !== confirm.normalize('NFC')) return 'mismatch'
  return null
}

/** Extracts `token` from a `#token=...` location hash. */
export function parseHashToken(hash: string): string | null {
  const raw = hash.startsWith('#') ? hash.slice(1) : hash
  if (!raw) return null
  const token = new URLSearchParams(raw).get('token')?.trim() ?? ''
  return token.length > 0 ? token : null
}

/** Ensures redirects stay inside the web app. */
export function safeNextPath(raw: string | null | undefined): string {
  if (!raw || raw === '/') return '/app'
  if (raw.length > 200) return '/app'
  if (!raw.startsWith('/') || raw.startsWith('//') || raw.startsWith('/\\')) return '/app'
  if (hasWhitespaceOrControl(raw)) return '/app'
  return raw
}
