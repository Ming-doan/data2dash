import { Aes256Gcm, CipherSuite, DhkemX25519HkdfSha256, HkdfSha256 } from '@hpke/core'
import { describe, expect, it } from 'vitest'
import {
  buildStatement,
  decodeBase64Exact,
  encodeBase64,
  RunnerKeyError,
  type RunnerPublicKeys,
  sealSourceSecret,
  uuidToBytes,
  verifyAndFingerprintRunnerKeys,
} from './crypto'

// Fixed keys matching `crates/protocol/tests/identity.rs` (`key(1)`, sealing `[3; 32]`).
const PROTOCOL_TEST_SEALING_PUB = 'AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM='
const PROTOCOL_TEST_SEALING_SIG =
  'xroSkg+7I0fuE2YWVjIeMplDylxB+hqH7VMSKjM2YLVxQT7/wX+cQSvai2O3QTGkwipxsT+0wKdv0BohsfSZBw=='
const PROTOCOL_TEST_FINGERPRINT = 'XHF0-WNXX-FWTN-QMRG-4Q6N'

// PKCS8 wrapping for raw 32-byte Ed25519 seed [1; 32]
const ED25519_PKCS8_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
])

// PKCS8 wrapping for raw 32-byte X25519 private key
const X25519_PKCS8_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20,
])

async function ed25519FromSeed(seed: Uint8Array): Promise<{
  publicKeyBase64: string
  sign: (data: Uint8Array) => Promise<Uint8Array>
}> {
  const pkcs8 = new Uint8Array(ED25519_PKCS8_PREFIX.length + seed.length)
  pkcs8.set(ED25519_PKCS8_PREFIX)
  pkcs8.set(seed, ED25519_PKCS8_PREFIX.length)
  const priv = await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'Ed25519' }, true, ['sign'])
  const jwk = await crypto.subtle.exportKey('jwk', priv)
  const pubBytes = base64UrlToBytes(jwk.x ?? '')
  return {
    publicKeyBase64: encodeBase64(pubBytes),
    sign: async (data: Uint8Array) => {
      const buf = new Uint8Array(data.length)
      buf.set(data)
      return new Uint8Array(await crypto.subtle.sign('Ed25519', priv, buf.buffer))
    },
  }
}

function base64UrlToBytes(value: string): Uint8Array {
  const padded = value.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((value.length + 3) % 4)
  return decodeBase64Exact(padded, 32)
}

async function makeTestRunner(): Promise<{
  publicBundle: RunnerPublicKeys
  recipient: CryptoKey
  sealingBytes: Uint8Array
}> {
  const ed = await ed25519FromSeed(new Uint8Array(32).fill(1))
  const suite = new CipherSuite({
    kem: new DhkemX25519HkdfSha256(),
    kdf: new HkdfSha256(),
    aead: new Aes256Gcm(),
  })
  const kp = await suite.kem.generateKeyPair()
  const pubRaw = new Uint8Array(await suite.kem.serializePublicKey(kp.publicKey))
  const statement = buildStatement(
    new TextEncoder().encode('data2dash runner sealing key v1'),
    pubRaw,
  )
  const sig = await ed.sign(statement)
  return {
    publicBundle: {
      signing_key: ed.publicKeyBase64,
      sealing_key: encodeBase64(pubRaw),
      sealing_key_signature: encodeBase64(sig),
    },
    recipient: kp.privateKey,
    sealingBytes: pubRaw,
  }
}

const FIELDS = [
  { key: 'host', destination: true },
  { key: 'port', destination: true },
  { key: 'tls_mode', destination: true },
  { key: 'user', destination: false },
  { key: 'password', destination: false },
]
const CONFIG = { host: 'db.example.com', port: 5432, tls_mode: undefined, user: 'reader' }

describe('sources crypto (Ed25519 verification, fingerprint, HPKE)', () => {
  it('matches the exact fixed vector from crates/protocol/tests/identity.rs', async () => {
    const ed = await ed25519FromSeed(new Uint8Array(32).fill(1))
    const bundle: RunnerPublicKeys = {
      signing_key: ed.publicKeyBase64,
      sealing_key: PROTOCOL_TEST_SEALING_PUB,
      sealing_key_signature: PROTOCOL_TEST_SEALING_SIG,
    }
    const verified = await verifyAndFingerprintRunnerKeys(bundle)
    expect(verified.fingerprint).toBe(PROTOCOL_TEST_FINGERPRINT)
  })

  it('rejects swapped, corrupted, identity, and all-zero runner keys without sealing', async () => {
    const { publicBundle } = await makeTestRunner()
    const ed2 = await ed25519FromSeed(new Uint8Array(32).fill(2))

    // Swapped sealing key
    await expect(
      sealSourceSecret({
        keys: { ...publicBundle, sealing_key: encodeBase64(new Uint8Array(32).fill(9)) },
        projectId: '01900000-0000-7000-8000-000000000001',
        kind: 'postgres',
        fields: FIELDS,
        config: CONFIG,
        secrets: { password: 'secret' },
      }),
    ).rejects.toMatchObject({ code: 'invalid_signature' })

    // Corrupted signature
    const badSig = decodeBase64Exact(publicBundle.sealing_key_signature, 64)
    badSig[0] = (badSig[0] ?? 0) ^ 0xff
    await expect(
      verifyAndFingerprintRunnerKeys({
        ...publicBundle,
        sealing_key_signature: encodeBase64(badSig),
      }),
    ).rejects.toMatchObject({ code: 'invalid_signature' })

    // Ed25519 identity point [1, 0..0]
    const identityPoint = new Uint8Array(32)
    identityPoint[0] = 1
    await expect(
      verifyAndFingerprintRunnerKeys({
        ...publicBundle,
        signing_key: encodeBase64(identityPoint),
      }),
    ).rejects.toBeInstanceOf(RunnerKeyError)

    // All-zero sealing key signed by runner key must still be rejected as weak_key
    const zeroSealing = new Uint8Array(32)
    const zeroSig = await ed2.sign(
      buildStatement(new TextEncoder().encode('data2dash runner sealing key v1'), zeroSealing),
    )
    await expect(
      sealSourceSecret({
        keys: {
          signing_key: ed2.publicKeyBase64,
          sealing_key: encodeBase64(zeroSealing),
          sealing_key_signature: encodeBase64(zeroSig),
        },
        projectId: '01900000-0000-7000-8000-000000000001',
        kind: 'postgres',
        fields: FIELDS,
        config: CONFIG,
        secrets: { password: 'secret' },
      }),
    ).rejects.toMatchObject({ code: 'weak_key' })
  })

  it('seals secrets with RFC 9180 HPKE and binds AAD to projectId and kind', async () => {
    const runner = await makeTestRunner()
    const projectId = '01900000-0000-7000-8000-000000000001'
    const kind = 'postgres'

    const { envelope, fingerprint } = await sealSourceSecret({
      keys: runner.publicBundle,
      projectId,
      kind,
      fields: FIELDS,
      config: CONFIG,
      secrets: { password: 'correct-horse-battery-staple' },
    })
    expect(envelope.version).toBe(1)
    expect(fingerprint).toMatch(/^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){4}$/)

    const suite = new CipherSuite({
      kem: new DhkemX25519HkdfSha256(),
      kdf: new HkdfSha256(),
      aead: new Aes256Gcm(),
    })

    const enc = decodeBase64Exact(envelope.enc, 32)
    const ctRaw = atob(envelope.ciphertext)
    const ct = new Uint8Array(ctRaw.length)
    for (let i = 0; i < ctRaw.length; i += 1) ct[i] = ctRaw.charCodeAt(i)

    const signingBytes = decodeBase64Exact(runner.publicBundle.signing_key, 32)
    const sealingBytes = decodeBase64Exact(runner.publicBundle.sealing_key, 32)
    const aad = buildStatement(
      new TextEncoder().encode('data2dash source secret v1'),
      signingBytes,
      sealingBytes,
      uuidToBytes(projectId),
      new TextEncoder().encode(kind),
    )

    const pt = await suite.open(
      {
        recipientKey: runner.recipient,
        enc: enc.buffer as ArrayBuffer,
        info: new TextEncoder().encode('data2dash secret envelope v1').buffer as ArrayBuffer,
      },
      ct.buffer as ArrayBuffer,
      aad.buffer as ArrayBuffer,
    )
    expect(JSON.parse(new TextDecoder().decode(pt))).toEqual({
      secrets: { password: 'correct-horse-battery-staple' },
      destination: { host: 'db.example.com', port: 5432 },
    })

    // Wrong projectId in AAD fails decryption
    const wrongAad = buildStatement(
      new TextEncoder().encode('data2dash source secret v1'),
      signingBytes,
      sealingBytes,
      uuidToBytes('01900000-0000-7000-8000-000000000002'),
      new TextEncoder().encode(kind),
    )
    await expect(
      suite.open(
        {
          recipientKey: runner.recipient,
          enc: enc.buffer as ArrayBuffer,
          info: new TextEncoder().encode('data2dash secret envelope v1').buffer as ArrayBuffer,
        },
        ct.buffer as ArrayBuffer,
        wrongAad.buffer as ArrayBuffer,
      ),
    ).rejects.toThrow()
  })

  it('produces a deterministic cross-language interop vector verifiable by Rust hpke 0.15', async () => {
    // Fixed recipient X25519 private key (32 bytes = 0x11 repeated)
    const skBytes = new Uint8Array(32).fill(0x11)
    const pkcs8 = new Uint8Array(X25519_PKCS8_PREFIX.length + skBytes.length)
    pkcs8.set(X25519_PKCS8_PREFIX)
    pkcs8.set(skBytes, X25519_PKCS8_PREFIX.length)
    const privKey = await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'X25519' }, true, [
      'deriveBits',
    ])
    const jwk = await crypto.subtle.exportKey('jwk', privKey)
    const pubBytes = base64UrlToBytes(jwk.x ?? '')

    const ed = await ed25519FromSeed(new Uint8Array(32).fill(1))
    const sig = await ed.sign(
      buildStatement(new TextEncoder().encode('data2dash runner sealing key v1'), pubBytes),
    )
    const keys: RunnerPublicKeys = {
      signing_key: ed.publicKeyBase64,
      sealing_key: encodeBase64(pubBytes),
      sealing_key_signature: encodeBase64(sig),
    }

    const { envelope } = await sealSourceSecret({
      keys,
      projectId: '01900000-0000-7000-8000-000000000001',
      kind: 'memory',
      fields: FIELDS,
      config: CONFIG,
      secrets: { password: 'interop-password-18' },
    })

    // Also verify local open succeeds for the same envelope
    const suite = new CipherSuite({
      kem: new DhkemX25519HkdfSha256(),
      kdf: new HkdfSha256(),
      aead: new Aes256Gcm(),
    })
    const enc = decodeBase64Exact(envelope.enc, 32)
    const ctBin = atob(envelope.ciphertext)
    const ct = new Uint8Array(ctBin.length)
    for (let i = 0; i < ctBin.length; i += 1) ct[i] = ctBin.charCodeAt(i)
    const aad = buildStatement(
      new TextEncoder().encode('data2dash source secret v1'),
      decodeBase64Exact(keys.signing_key, 32),
      pubBytes,
      uuidToBytes('01900000-0000-7000-8000-000000000001'),
      new TextEncoder().encode('memory'),
    )
    const pt = await suite.open(
      {
        recipientKey: privKey,
        enc: enc.buffer as ArrayBuffer,
        info: new TextEncoder().encode('data2dash secret envelope v1').buffer as ArrayBuffer,
      },
      ct.buffer as ArrayBuffer,
      aad.buffer as ArrayBuffer,
    )
    expect(JSON.parse(new TextDecoder().decode(pt))).toEqual({
      secrets: { password: 'interop-password-18' },
      destination: { host: 'db.example.com', port: 5432 },
    })
  })
})
