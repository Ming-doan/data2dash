import type { Config, Field } from '../api'
import { holdsPassword } from '../connectionUrl'

/** What is typed, by field key. A secret is here only until it is sealed. */
export type Values = Record<string, string | boolean>

export type FieldIssue =
  | { code: 'required' | 'number' | 'pattern' | 'password' }
  | { code: 'min' | 'max' | 'max_length'; limit: number }

export function initialValues(fields: readonly Field[]): Values {
  return Object.fromEntries(
    fields.map((field) => {
      if (field.kind === 'boolean') return [field.key, field.default_value === true]
      return [field.key, field.default_value == null ? '' : String(field.default_value)]
    }),
  )
}

export function withDefaults(values: Values, defaults: unknown): Values {
  const next = { ...values }
  for (const [key, value] of Object.entries((defaults ?? {}) as Config)) {
    if (key in next) next[key] = typeof value === 'boolean' ? value : String(value)
  }
  return next
}

/** The values without the passwords, for a step back. */
export function withoutSecrets(fields: readonly Field[], values: Values): Values {
  const next = { ...values }
  for (const field of fields) if (field.secret) next[field.key] = ''
  return next
}

function textOf(field: Field, values: Values): string {
  const raw = values[field.key]
  const text = typeof raw === 'string' ? raw : ''
  // Spaces can be part of a password, and line ends part of a certificate.
  return field.secret || field.kind === 'textarea' ? text : text.trim()
}

export function fieldIssue(field: Field, values: Values): FieldIssue | undefined {
  if (field.kind === 'boolean') return undefined
  const text = textOf(field, values)
  if (text.trim() === '' && !(field.secret && text !== '')) {
    return field.required ? { code: 'required' } : undefined
  }
  const limits = field.validation
  if (limits?.max_length != null && [...text].length > limits.max_length) {
    return { code: 'max_length', limit: limits.max_length }
  }
  if (field.secret) return undefined
  if (holdsPassword(text)) return { code: 'password' }
  if (field.kind === 'number') {
    const number = Number(text)
    if (!Number.isSafeInteger(number)) return { code: 'number' }
    if (limits?.min != null && number < limits.min) return { code: 'min', limit: limits.min }
    if (limits?.max != null && number > limits.max) return { code: 'max', limit: limits.max }
  }
  if (limits?.pattern) {
    let pattern: RegExp | undefined
    try {
      pattern = new RegExp(`^(?:${limits.pattern})$`, 'u')
    } catch {
      // The runner checks it again. A pattern of another dialect does not block the form.
    }
    if (pattern && !pattern.test(text)) return { code: 'pattern' }
  }
  return undefined
}

/** The settings that the server may see: no secret, and nothing that was left empty. */
export function buildConfig(fields: readonly Field[], values: Values): Config {
  const config: Config = {}
  for (const field of fields) {
    if (field.secret) continue
    if (field.kind === 'boolean') {
      config[field.key] = values[field.key] === true
      continue
    }
    const text = textOf(field, values)
    if (text.trim() === '') continue
    config[field.key] = field.kind === 'number' ? Number(text) : text
  }
  return config
}

export function buildSecrets(fields: readonly Field[], values: Values): Record<string, string> {
  return Object.fromEntries(
    fields
      .filter((field) => field.secret)
      .map((field) => [field.key, textOf(field, values)] as const)
      .filter(([, value]) => value !== ''),
  )
}
