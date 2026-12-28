import { describe, expect, it } from 'vitest'
import {
  parseHashToken,
  safeNextPath,
  validateEmail,
  validateLoginPassword,
  validateNewPassword,
  validatePasswordConfirmation,
} from './validation'

describe('auth validation', () => {
  it('accepts ASCII local parts and international domain names', () => {
    expect(validateEmail("  Ada.O'Brien+news@Example.COM ")).toBeNull()
    expect(validateEmail('ada@bücher.example')).toBeNull()
    expect(validateEmail('ada@xn--bcher-kva.example')).toBeNull()
  })

  it('rejects empty, non-ASCII local parts, and malformed email addresses', () => {
    expect(validateEmail('')).toBe('required')
    expect(validateEmail('   ')).toBe('required')

    for (const invalid of [
      'ada',
      'ada@',
      '@example.com',
      'üser@example.com',
      'ａｄａ@example.com',
      'ada\u{200b}@example.com',
      '.ada@example.com',
      'a..da@example.com',
      'ada@example.com.',
      'ada@exa mple.com',
      'ada@[192.0.2.1]',
      `${'a'.repeat(65)}@example.com`,
    ]) {
      expect(validateEmail(invalid), invalid).toBe('invalid')
    }
  })

  it('validates login and new passwords by Unicode character count after NFC normalization', () => {
    expect(validateLoginPassword('')).toBe('required')
    expect(validateLoginPassword('x')).toBeNull()

    expect(validateNewPassword('')).toBe('required')
    expect(validateNewPassword('short-one')).toBe('too_short')
    expect(validateNewPassword('mật khẩu!')).toBe('too_short')
    expect(validateNewPassword('ten-chars!')).toBeNull()
    expect(validateNewPassword('mật khẩu 1')).toBeNull()
    expect(validateNewPassword('a'.repeat(257))).toBe('too_long')

    const composed = 'm\u{1ead}t kh\u{1ea9}u d\u{e0}i'
    const decomposed = 'ma\u{323}\u{302}t kha\u{302}\u{309}u da\u{300}i'
    expect(validatePasswordConfirmation(composed, decomposed)).toBeNull()
    expect(validatePasswordConfirmation(composed, '')).toBe('required')
    expect(validatePasswordConfirmation(composed, 'different password')).toBe('mismatch')
  })

  it('extracts hash tokens and restricts next paths to local routes', () => {
    expect(parseHashToken('#token=abc123')).toBe('abc123')
    expect(parseHashToken('#foo=1&token=def456')).toBe('def456')
    expect(parseHashToken('')).toBeNull()
    expect(parseHashToken('#token=   ')).toBeNull()

    expect(safeNextPath('/projects?view=grid')).toBe('/projects?view=grid')
    expect(safeNextPath(undefined)).toBe('/app')
    expect(safeNextPath('')).toBe('/app')
    expect(safeNextPath('/')).toBe('/app')
    expect(safeNextPath('https://evil.example.com')).toBe('/app')
    expect(safeNextPath('//evil.example.com')).toBe('/app')
    expect(safeNextPath('/\\evil.example.com')).toBe('/app')
    expect(safeNextPath('javascript:alert(1)')).toBe('/app')
  })
})
