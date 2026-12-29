export type PostgresTlsMode = 'require' | 'disable'

export interface ParsedPostgresUrl {
  config: {
    host: string
    port: number
    database: string
    username: string
    tls_mode: PostgresTlsMode
  }
  secrets: {
    password?: string
  }
}

export type PostgresUrlErrorCode =
  | 'empty_url'
  | 'unsupported_scheme'
  | 'invalid_url'
  | 'invalid_encoding'
  | 'missing_host'
  | 'multiple_hosts'
  | 'invalid_port'
  | 'missing_username'
  | 'unsupported_sslmode'
  | 'unsupported_query_param'

export class PostgresUrlError extends Error {
  readonly code: PostgresUrlErrorCode

  constructor(code: PostgresUrlErrorCode, message: string) {
    // Error messages are always static so pasted passwords or hosts never reach logs.
    super(message)
    this.name = 'PostgresUrlError'
    this.code = code
  }
}

function safeDecode(raw: string): string {
  try {
    return decodeURIComponent(raw)
  } catch {
    throw new PostgresUrlError('invalid_encoding', 'Invalid percent-encoding in connection URL')
  }
}

function parseSslMode(raw: string | undefined): PostgresTlsMode {
  if (raw === undefined || raw === '') {
    return 'require'
  }
  switch (raw.toLowerCase()) {
    case 'require':
    case 'verify-full':
      return 'require'
    case 'disable':
      return 'disable'
    default:
      throw new PostgresUrlError(
        'unsupported_sslmode',
        'Unsupported sslmode: use require, verify-full, or disable',
      )
  }
}

function parseAuthorityPort(authority: string): number | undefined {
  // Strip userinfo if present, then inspect optional `:port` outside IPv6 `[...]`.
  const atIdx = authority.lastIndexOf('@')
  const hostPort = atIdx >= 0 ? authority.slice(atIdx + 1) : authority
  if (hostPort.startsWith('[')) {
    const closeIdx = hostPort.indexOf(']')
    if (closeIdx < 0) {
      throw new PostgresUrlError('invalid_url', 'Invalid IPv6 host in connection URL')
    }
    const rest = hostPort.slice(closeIdx + 1)
    if (rest === '') return undefined
    if (!rest.startsWith(':')) {
      throw new PostgresUrlError('invalid_url', 'Invalid authority in connection URL')
    }
    return parsePortText(rest.slice(1))
  }
  const colonIdx = hostPort.indexOf(':')
  if (colonIdx < 0) return undefined
  if (hostPort.indexOf(':', colonIdx + 1) >= 0) {
    throw new PostgresUrlError('invalid_url', 'Invalid host or port in connection URL')
  }
  return parsePortText(hostPort.slice(colonIdx + 1))
}

function parsePortText(raw: string): number {
  if (!/^\d+$/.test(raw)) {
    throw new PostgresUrlError('invalid_port', 'Port must be a number between 1 and 65535')
  }
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new PostgresUrlError('invalid_port', 'Port must be a number between 1 and 65535')
  }
  return port
}

/**
 * Decodes raw URI query parameters using `decodeURIComponent` once (matching libpq URI semantics,
 * where `+` stays literal `+` and `%25` is not double-decoded).
 */
function parseRawQueryParams(rawQuery: string): Map<string, string> {
  const map = new Map<string, string>()
  if (rawQuery.length === 0) return map
  for (const part of rawQuery.split('&')) {
    if (part.length === 0) continue
    const eqIdx = part.indexOf('=')
    const rawKey = eqIdx >= 0 ? part.slice(0, eqIdx) : part
    const rawVal = eqIdx >= 0 ? part.slice(eqIdx + 1) : ''
    const key = safeDecode(rawKey)
    const val = safeDecode(rawVal)
    map.set(key, val)
  }
  return map
}

/**
 * Parses a PostgreSQL connection URI (`postgres://` or `postgresql://`) in the browser.
 * Passwords are returned only inside `secrets` so they are never placed in server-bound `config`,
 * logs, or thrown error messages.
 */
export function parsePostgresUrl(rawInput: string): ParsedPostgresUrl {
  const trimmed = rawInput.trim()
  if (trimmed.length === 0) {
    throw new PostgresUrlError('empty_url', 'Connection URL cannot be empty')
  }

  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(trimmed)
  if (!schemeMatch) {
    throw new PostgresUrlError(
      'unsupported_scheme',
      'Connection URL must start with postgres:// or postgresql://',
    )
  }
  const scheme = schemeMatch[1]?.toLowerCase()
  if (scheme !== 'postgres' && scheme !== 'postgresql') {
    throw new PostgresUrlError(
      'unsupported_scheme',
      'Connection URL must start with postgres:// or postgresql://',
    )
  }

  const restAfterScheme = trimmed.slice(schemeMatch[0].length)
  const authorityEnd = restAfterScheme.search(/[/?#]/)
  const rawAuthority = authorityEnd >= 0 ? restAfterScheme.slice(0, authorityEnd) : restAfterScheme

  if (rawAuthority.length === 0) {
    throw new PostgresUrlError('missing_host', 'Connection URL is missing a host')
  }
  if (rawAuthority.includes(',')) {
    throw new PostgresUrlError(
      'multiple_hosts',
      'Multiple hosts in a connection URL are not supported',
    )
  }

  const explicitPort = parseAuthorityPort(rawAuthority)

  // Extract raw query string before WHATWG URL parsing so `+` and `%25` are decoded once.
  const withoutFragment = restAfterScheme.split('#', 1)[0] ?? ''
  const qIdx = withoutFragment.indexOf('?')
  const rawQuery = qIdx >= 0 ? withoutFragment.slice(qIdx + 1) : ''
  const queryParams = parseRawQueryParams(rawQuery)

  for (const rejected of ['host', 'hostaddr', 'port']) {
    if (queryParams.has(rejected)) {
      throw new PostgresUrlError(
        'unsupported_query_param',
        'Host and port must appear in the connection URL authority, not as query parameters',
      )
    }
  }

  // Replace the scheme with `http://` for authority/path parsing without throwing raw input.
  const normalizedForUrl = `http://${restAfterScheme}`
  let parsed: URL
  try {
    parsed = new URL(normalizedForUrl)
  } catch {
    throw new PostgresUrlError('invalid_url', 'Invalid PostgreSQL connection URL')
  }

  const hostRaw = parsed.hostname
  const host = hostRaw.startsWith('[') && hostRaw.endsWith(']') ? hostRaw.slice(1, -1) : hostRaw
  if (host.length === 0) {
    throw new PostgresUrlError('missing_host', 'Connection URL is missing a host')
  }

  const port = explicitPort ?? 5432
  const usernameParam = queryParams.get('user')
  const username = (
    usernameParam !== undefined ? usernameParam : safeDecode(parsed.username)
  ).trim()
  if (username.length === 0) {
    throw new PostgresUrlError('missing_username', 'Connection URL is missing a username')
  }

  const passwordParam = queryParams.get('password')
  const rawAuthorityPassword = parsed.password.length > 0 ? safeDecode(parsed.password) : undefined
  const password =
    passwordParam !== undefined
      ? passwordParam.length > 0
        ? passwordParam
        : undefined
      : rawAuthorityPassword

  const pathDb = parsed.pathname.replace(/^\/+/, '')
  const dbnameParam = queryParams.get('dbname')
  const databaseRaw = dbnameParam !== undefined ? dbnameParam : safeDecode(pathDb)
  const database = databaseRaw.trim().length > 0 ? databaseRaw.trim() : username || 'postgres'

  const tls_mode = parseSslMode(queryParams.get('sslmode'))

  const secrets: { password?: string } = {}
  if (password !== undefined) {
    secrets.password = password
  }

  return {
    config: {
      host,
      port,
      database,
      username,
      tls_mode,
    },
    secrets,
  }
}
