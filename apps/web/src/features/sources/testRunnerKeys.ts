import { Aes256Gcm, CipherSuite, DhkemX25519HkdfSha256, HkdfSha256 } from '@hpke/core'
import { buildStatement, decodeBase64Exact, encodeBase64, uuidToBytes } from './crypto'

const text = new TextEncoder()
const suite = () =>
  new CipherSuite({
    kem: new DhkemX25519HkdfSha256(),
    kdf: new HkdfSha256(),
    aead: new Aes256Gcm(),
  })
const buffer = (bytes: Uint8Array) => new Uint8Array(bytes).buffer

/** The keys of a runner made for one test, and a way to open what the browser sealed for it. */
export async function testRunnerKeys() {
  const signing = (await crypto.subtle.generateKey({ name: 'Ed25519' }, true, [
    'sign',
    'verify',
  ])) as CryptoKeyPair
  const signingKey = new Uint8Array(await crypto.subtle.exportKey('raw', signing.publicKey))
  const sealing = await suite().kem.generateKeyPair()
  const sealingKey = new Uint8Array(await suite().kem.serializePublicKey(sealing.publicKey))
  const statement = buildStatement(text.encode('data2dash runner sealing key v1'), sealingKey)
  const signature = await crypto.subtle.sign('Ed25519', signing.privateKey, buffer(statement))

  const open = async (
    envelope: { enc: string; ciphertext: string },
    projectId: string,
    kind: string,
  ) => {
    const bytes = (base64: string) =>
      decodeBase64Exact(base64, atob(base64).length).buffer as ArrayBuffer
    const aad = buildStatement(
      text.encode('data2dash source secret v1'),
      signingKey,
      sealingKey,
      uuidToBytes(projectId),
      text.encode(kind),
    )
    const plain = await suite().open(
      {
        recipientKey: sealing.privateKey,
        enc: bytes(envelope.enc),
        info: buffer(text.encode('data2dash secret envelope v1')),
      },
      bytes(envelope.ciphertext),
      buffer(aad),
    )
    return JSON.parse(new TextDecoder().decode(plain)) as {
      secrets: Record<string, string>
      destination: Record<string, unknown>
    }
  }

  return {
    keys: {
      signing_key: encodeBase64(signingKey),
      sealing_key: encodeBase64(sealingKey),
      sealing_key_signature: encodeBase64(new Uint8Array(signature)),
      fingerprint: undefined as unknown as string,
    },
    open,
  }
}
