import { Aes256Gcm, CipherSuite, DhkemX25519HkdfSha256, HkdfSha256 } from '@hpke/core'

const CROCKFORD_ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ'
const FINGERPRINT_SYMBOLS = 20
const HPKE_INFO_TEXT = 'data2dash secret envelope v1'
const MAX_SEALED_SECRET_BYTES = 65_536

const textEncoder = new TextEncoder()

// Known small-order X25519 points (with top bit masked to 0 when comparing).
const WEAK_X25519_POINTS_HEX = new Set([
  '0000000000000000000000000000000000000000000000000000000000000000',
  '0100000000000000000000000000000000000000000000000000000000000000',
  'e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800',
  '5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157',
  'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
  'edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
  'eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
])

const ED25519_IDENTITY_HEX = '0100000000000000000000000000000000000000000000000000000000000000'

export interface RunnerPublicKeys {
  signing_key: string
  sealing_key: string
  sealing_key_signature: string
  fingerprint?: string | undefined
}

export interface SealedSecretEnvelope {
  version: 1
  enc: string
  ciphertext: string
}

export type RunnerKeyErrorCode =
  'invalid_encoding' | 'invalid_signature' | 'weak_key' | 'seal_failed'

export class RunnerKeyError extends Error {
  readonly code: RunnerKeyErrorCode

  constructor(code: RunnerKeyErrorCode, message: string) {
    super(message)
    this.name = 'RunnerKeyError'
    this.code = code
  }
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy = new Uint8Array(bytes.byteLength)
  copy.set(bytes)
  return copy.buffer
}

function toHex(bytes: Uint8Array): string {
  let hex = ''
  for (const byte of bytes) {
    hex += byte.toString(16).padStart(2, '0')
  }
  return hex
}

function isAllZero(bytes: Uint8Array): boolean {
  return bytes.every((b) => b === 0)
}

function isWeakX25519Point(bytes: Uint8Array): boolean {
  if (bytes.length !== 32) return true
  const normalized = new Uint8Array(bytes)
  normalized[31] = (normalized[31] ?? 0) & 0x7f
  return WEAK_X25519_POINTS_HEX.has(toHex(normalized))
}

function isWeakEd25519Key(bytes: Uint8Array): boolean {
  if (bytes.length !== 32) return true
  return isAllZero(bytes) || toHex(bytes) === ED25519_IDENTITY_HEX
}

export function decodeBase64Exact(encoded: string, expectedLength: number): Uint8Array {
  if (typeof encoded !== 'string' || encoded.length === 0 || encoded.length % 4 !== 0) {
    throw new RunnerKeyError('invalid_encoding', 'Invalid base64 encoding')
  }
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(encoded)) {
    throw new RunnerKeyError('invalid_encoding', 'Invalid base64 characters')
  }
  let raw: string
  try {
    raw = atob(encoded)
  } catch {
    throw new RunnerKeyError('invalid_encoding', 'Failed to decode base64')
  }
  if (raw.length !== expectedLength) {
    throw new RunnerKeyError(
      'invalid_encoding',
      `Expected ${expectedLength} bytes, got ${raw.length}`,
    )
  }
  const out = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i += 1) {
    out[i] = raw.charCodeAt(i)
  }
  return out
}

export function encodeBase64(bytes: Uint8Array): string {
  let binary = ''
  for (const byte of bytes) {
    binary += String.fromCharCode(byte)
  }
  return btoa(binary)
}

export function buildStatement(...parts: Uint8Array[]): Uint8Array {
  let total = 0
  for (const part of parts) {
    total += 4 + part.byteLength
  }
  const out = new Uint8Array(total)
  const view = new DataView(out.buffer)
  let offset = 0
  for (const part of parts) {
    view.setUint32(offset, part.byteLength, false)
    offset += 4
    out.set(part, offset)
    offset += part.byteLength
  }
  return out
}

export function uuidToBytes(uuid: string): Uint8Array {
  const hex = uuid.replace(/-/g, '')
  if (!/^[0-9a-fA-F]{32}$/.test(hex) || uuid.length !== 36) {
    throw new RunnerKeyError('invalid_encoding', 'Invalid UUID')
  }
  const bytes = new Uint8Array(16)
  for (let i = 0; i < 16; i += 1) {
    bytes[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16)
  }
  return bytes
}

export async function computeRunnerFingerprint(
  signingKey: Uint8Array,
  sealingKey: Uint8Array,
): Promise<string> {
  if (signingKey.byteLength !== 32 || sealingKey.byteLength !== 32) {
    throw new RunnerKeyError('invalid_encoding', 'Runner public keys must be 32 bytes')
  }
  const statement = buildStatement(
    textEncoder.encode('data2dash runner fingerprint v1'),
    signingKey,
    sealingKey,
  )
  const digest = new Uint8Array(
    await globalThis.crypto.subtle.digest('SHA-256', toArrayBuffer(statement)),
  )
  const symbols: string[] = []
  for (let symbol = 0; symbol < FINGERPRINT_SYMBOLS; symbol += 1) {
    let value = 0
    for (let bit = 0; bit < 5; bit += 1) {
      const position = symbol * 5 + bit
      const byte = digest[Math.floor(position / 8)] ?? 0
      const bitVal = (byte >> (7 - (position % 8))) & 1
      value = (value << 1) | bitVal
    }
    const ch = CROCKFORD_ALPHABET[value]
    if (!ch) {
      throw new RunnerKeyError('seal_failed', 'Fingerprint alphabet index out of range')
    }
    symbols.push(ch)
  }
  const groups: string[] = []
  for (let i = 0; i < symbols.length; i += 4) {
    groups.push(symbols.slice(i, i + 4).join(''))
  }
  return groups.join('-')
}

export async function verifyAndFingerprintRunnerKeys(
  keys: RunnerPublicKeys,
): Promise<{ signingKey: Uint8Array; sealingKey: Uint8Array; fingerprint: string }> {
  const signingKey = decodeBase64Exact(keys.signing_key, 32)
  const sealingKey = decodeBase64Exact(keys.sealing_key, 32)
  const signature = decodeBase64Exact(keys.sealing_key_signature, 64)

  if (isWeakEd25519Key(signingKey)) {
    throw new RunnerKeyError('weak_key', 'Runner signing key is weak or all-zero')
  }
  if (isWeakX25519Point(sealingKey)) {
    throw new RunnerKeyError('weak_key', 'Runner sealing key is weak or all-zero')
  }

  let cryptoKey: CryptoKey
  try {
    cryptoKey = await globalThis.crypto.subtle.importKey(
      'raw',
      toArrayBuffer(signingKey),
      { name: 'Ed25519' },
      false,
      ['verify'],
    )
  } catch {
    throw new RunnerKeyError('invalid_signature', 'Runner signing key is not a valid Ed25519 key')
  }

  const statement = buildStatement(
    textEncoder.encode('data2dash runner sealing key v1'),
    sealingKey,
  )
  let valid = false
  try {
    valid = await globalThis.crypto.subtle.verify(
      'Ed25519',
      cryptoKey,
      toArrayBuffer(signature),
      toArrayBuffer(statement),
    )
  } catch {
    valid = false
  }

  if (!valid) {
    throw new RunnerKeyError(
      'invalid_signature',
      'Runner sealing key signature verification failed',
    )
  }

  const fingerprint = await computeRunnerFingerprint(signingKey, sealingKey)
  if (keys.fingerprint !== undefined && keys.fingerprint !== fingerprint) {
    throw new RunnerKeyError(
      'invalid_signature',
      'Runner fingerprint does not match the verified public keys',
    )
  }

  return { signingKey, sealingKey, fingerprint }
}

export async function verifyRunnerKeys(keys: RunnerPublicKeys): Promise<string> {
  const { fingerprint } = await verifyAndFingerprintRunnerKeys(keys)
  return fingerprint
}

export interface DestinationField {
  key: string
  destination: boolean
}

function destinationOf(
  fields: readonly DestinationField[],
  config: Record<string, unknown>,
): Record<string, unknown> {
  return Object.fromEntries(
    fields
      .filter((field) => field.destination && config[field.key] !== undefined)
      .map((field) => [field.key, config[field.key]]),
  )
}

/**
 * Seals the secrets together with the settings that decide where they go. `config` must be the same
 * object that is sent to the server, because the runner refuses the secrets for any other settings.
 */
export async function sealSourceSecret(params: {
  keys: RunnerPublicKeys
  projectId: string
  kind: string
  fields: readonly DestinationField[]
  config: Record<string, unknown>
  secrets: Record<string, string>
}): Promise<{ envelope: SealedSecretEnvelope; fingerprint: string }> {
  const { signingKey, sealingKey, fingerprint } = await verifyAndFingerprintRunnerKeys(params.keys)
  const projectBytes = uuidToBytes(params.projectId)
  const aad = buildStatement(
    textEncoder.encode('data2dash source secret v1'),
    signingKey,
    sealingKey,
    projectBytes,
    textEncoder.encode(params.kind),
  )
  const plaintext = textEncoder.encode(
    JSON.stringify({
      secrets: params.secrets,
      destination: destinationOf(params.fields, params.config),
    }),
  )
  if (plaintext.byteLength > MAX_SEALED_SECRET_BYTES - 16) {
    throw new RunnerKeyError('seal_failed', 'Secret payload exceeds maximum allowed size')
  }

  const suite = new CipherSuite({
    kem: new DhkemX25519HkdfSha256(),
    kdf: new HkdfSha256(),
    aead: new Aes256Gcm(),
  })

  try {
    const recipientPublicKey = await suite.kem.deserializePublicKey(toArrayBuffer(sealingKey))
    const info = textEncoder.encode(HPKE_INFO_TEXT)
    const { enc, ct } = await suite.seal(
      { recipientPublicKey, info: toArrayBuffer(info) },
      toArrayBuffer(plaintext),
      toArrayBuffer(aad),
    )
    if (ct.byteLength > MAX_SEALED_SECRET_BYTES) {
      throw new RunnerKeyError('seal_failed', 'Sealed secret exceeds maximum allowed size')
    }
    return {
      envelope: {
        version: 1,
        enc: encodeBase64(new Uint8Array(enc)),
        ciphertext: encodeBase64(new Uint8Array(ct)),
      },
      fingerprint,
    }
  } catch (error) {
    if (error instanceof RunnerKeyError) {
      throw error
    }
    throw new RunnerKeyError('seal_failed', 'Failed to encrypt secret for runner')
  }
}
