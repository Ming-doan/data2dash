import type { Field } from './api'

export type ConnectionUrlErrorCode =
  | 'unsupported_scheme'
  | 'invalid_url'
  | 'invalid_encoding'
  | 'missing_host'
  | 'multiple_hosts'
  | 'invalid_port'
  | 'missing_username'
  | 'unsupported_tls_mode'
  | 'unsupported_query_param'

export class ConnectionUrlError extends Error {
  readonly code: ConnectionUrlErrorCode

  // The message is only the code, so that no part of a pasted address reaches a log.
  constructor(code: ConnectionUrlErrorCode) {
    super(code)
    this.name = 'ConnectionUrlError'
    this.code = code
  }
}

export interface ParsedConnectionUrl {
  /** Values of the form, by field key. They hold no password. */
  values: Record<string, string>
  password?: string | undefined
}

const PASSWORD_PARAMETER = /((?:password|pwd)\s*=\s*)('(?:\\.|[^'\\])*'?|[^&\s;]*)/gi

/**
 * The same text without the passwords in it. It takes away too much rather than too little, also
 * from a text that is no valid address.
 */
export function removePassword(text: string): string {
  const scheme = /^\s*[a-z][a-z0-9+.-]*:\/\//i.exec(text)?.[0] ?? ''
  let rest = text.slice(scheme.length)
  const at = rest.lastIndexOf('@')
  const colon = rest.indexOf(':')
  if (colon >= 0 && colon < at && !/[/?#@]/.test(rest.slice(0, colon))) {
    rest = rest.slice(0, colon) + rest.slice(at)
  }
  return (scheme + rest).replace(PASSWORD_PARAMETER, '$1')
}

/** Whether a text that is not a password field holds a password, as an address or as a setting. */
export function holdsPassword(text: string): boolean {
  return /[a-z][a-z0-9+.-]*:\/\/[^\s/]*:[^\s]*@|^[^\s/:@]+:[^\s/]+@|(password|pwd)\s*=/i.test(text)
}

function decode(raw: string): string {
  try {
    return decodeURIComponent(raw)
  } catch {
    throw new ConnectionUrlError('invalid_encoding')
  }
}

function checkPort(authority: string): string | undefined {
  const hostPort = authority.slice(authority.lastIndexOf('@') + 1)
  let port: string
  if (hostPort.startsWith('[')) {
    const close = hostPort.indexOf(']')
    const after = close < 0 ? '?' : hostPort.slice(close + 1)
    if (after === '') return undefined
    if (!after.startsWith(':')) throw new ConnectionUrlError('invalid_url')
    port = after.slice(1)
  } else {
    const parts = hostPort.split(':')
    if (parts.length > 2) throw new ConnectionUrlError('invalid_url')
    if (parts.length < 2) return undefined
    port = parts[1] ?? ''
  }
  if (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535) {
    throw new ConnectionUrlError('invalid_port')
  }
  return String(Number(port))
}

// Each part is decoded once, so `+` stays `+`, as in the addresses of the databases.
function queryParameters(query: string): Map<string, string> {
  const map = new Map<string, string>()
  for (const part of query.split('&')) {
    if (part === '') continue
    const equals = part.indexOf('=')
    const key = equals < 0 ? part : part.slice(0, equals)
    map.set(decode(key).toLowerCase(), decode(equals < 0 ? '' : part.slice(equals + 1)))
  }
  return map
}

/** The option of the TLS field that an `sslmode` or `ssl-mode` of an address means. */
function tlsMode(raw: string, field: Field): string {
  const name = raw.toLowerCase().replaceAll('-', '_')
  const offered = new Set(field.options.map((option) => option.value))
  const wanted: Record<string, string[]> = {
    require: ['require'],
    required: ['require'],
    verify_full: ['verify_full', 'require'],
    verify_identity: ['verify_full', 'require'],
    disable: ['disable'],
    disabled: ['disable'],
  }
  const value = wanted[name]?.find((candidate) => offered.has(candidate))
  if (!value) throw new ConnectionUrlError('unsupported_tls_mode')
  return value
}

/**
 * Reads the address of a database in the browser. `schemes` are the ones of the connector, and
 * `fields` its form, whose defaults fill what the address leaves out.
 */
export function parseConnectionUrl(
  input: string,
  schemes: readonly string[],
  fields: readonly Field[],
): ParsedConnectionUrl {
  const trimmed = input.trim()
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(trimmed)
  if (!scheme || !schemes.includes((scheme[1] ?? '').toLowerCase())) {
    throw new ConnectionUrlError('unsupported_scheme')
  }
  const rest = trimmed.slice(scheme[0].length)
  const end = rest.search(/[/?#]/)
  const authority = end < 0 ? rest : rest.slice(0, end)
  // An `@` further on means that a password was not percent-encoded and cut the address.
  if (rest.lastIndexOf('@') >= authority.length) throw new ConnectionUrlError('invalid_url')
  if (authority === '') throw new ConnectionUrlError('missing_host')
  if (authority.includes(',')) throw new ConnectionUrlError('multiple_hosts')
  const port = checkPort(authority)

  const beforeFragment = rest.split('#', 1)[0] ?? ''
  const question = beforeFragment.indexOf('?')
  const query = queryParameters(question < 0 ? '' : beforeFragment.slice(question + 1))
  if (['host', 'hostaddr', 'port'].some((key) => query.has(key))) {
    throw new ConnectionUrlError('unsupported_query_param')
  }

  let url: URL
  try {
    url = new URL(`http://${rest}`)
  } catch {
    throw new ConnectionUrlError('invalid_url')
  }
  const host = url.hostname.replace(/^\[|\]$/g, '')
  if (host === '') throw new ConnectionUrlError('missing_host')
  const username = (query.get('user') ?? decode(url.username)).trim()
  if (username === '') throw new ConnectionUrlError('missing_username')
  const password = query.get('password') ?? decode(url.password)
  const database = (query.get('dbname') ?? decode(url.pathname.replace(/^\/+/, ''))).trim()
  const tls = query.get('sslmode') ?? query.get('ssl-mode')

  const values: Record<string, string> = {}
  for (const field of fields) {
    const fallback = field.default_value == null ? '' : String(field.default_value)
    if (field.key === 'host') values.host = host
    else if (field.key === 'port') values.port = port ?? fallback
    else if (field.key === 'database') values.database = database || fallback
    else if (field.key === 'username') values.username = username
    else if (field.key === 'tls_mode') values.tls_mode = tls ? tlsMode(tls, field) : fallback
  }
  return { values, password: password === '' ? undefined : password }
}
