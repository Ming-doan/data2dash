// Trusted Deno sandbox entry point. Static imports pre-load only the four pinned
// pure-ESM libraries into the module graph before user code runs under --deny-read.
import 'html'
import 'csv'
import 'date'
import 'stats'

interface InitMessage {
  nonce: string
  code: string
  params: Record<string, unknown>
  limits: {
    max_rows: number
    max_result_bytes: number
  }
}

interface RpcReply {
  id: number
  result?: unknown
  error?: {
    code?: string
    message?: string
  }
}

interface PendingCall {
  resolve: (value: unknown) => void
  reject: (reason: Error) => void
}

const denoStdin = Deno.stdin
const denoStdout = Deno.stdout
const denoExit = Deno.exit

const textEncoder = new TextEncoder()
const textDecoder = new TextDecoder()
const jsonParse = JSON.parse
const jsonStringify = JSON.stringify
const objectDefineProperty = Object.defineProperty
const objectFreeze = Object.freeze
const objectKeys = Object.keys
const objectCreate = Object.create
const arrayIsArray = Array.isArray
const mapProtoGet = Map.prototype.get
const mapProtoSet = Map.prototype.set
const mapProtoDelete = Map.prototype.delete
const mapProtoValues = Map.prototype.values
const promiseCtor = Promise
const errorCtor = Error
const uint8ArrayCtor = Uint8Array
const encodeUriComponent = encodeURIComponent
const atobFn = globalThis.atob
const btoaFn = globalThis.btoa

const MAX_LOG_CHARS = 4096
const ROW_BATCH_SIZE = 200
const ROW_BATCH_BYTES = 200 * 1024

class SandboxRpcError extends errorCtor {
  readonly code: string

  constructor(code: string, message: string) {
    super(message)
    this.name = 'SandboxRpcError'
    this.code = code
  }
}

function createLineReader(stream: typeof Deno.stdin): () => Promise<string | null> {
  let buffer = new uint8ArrayCtor(0)
  const chunk = new uint8ArrayCtor(64 * 1024)

  return async (): Promise<string | null> => {
    while (true) {
      const nl = buffer.indexOf(10)
      if (nl !== -1) {
        const lineBytes = buffer.subarray(0, nl)
        const rest = buffer.subarray(nl + 1)
        const nextBuf = new uint8ArrayCtor(rest.length)
        nextBuf.set(rest)
        buffer = nextBuf
        return textDecoder.decode(lineBytes)
      }
      const n = await stream.read(chunk)
      if (n === null) {
        if (buffer.length === 0) {
          return null
        }
        const rem = textDecoder.decode(buffer)
        buffer = new uint8ArrayCtor(0)
        return rem
      }
      const merged = new uint8ArrayCtor(buffer.length + n)
      merged.set(buffer)
      merged.set(chunk.subarray(0, n), buffer.length)
      buffer = merged
    }
  }
}

async function writeAll(stream: typeof Deno.stdout, data: Uint8Array): Promise<void> {
  let offset = 0
  while (offset < data.length) {
    const written = await stream.write(data.subarray(offset))
    if (written <= 0) {
      throw new errorCtor('stdout closed')
    }
    offset += written
  }
}

function deepFreeze<T>(value: T): T {
  if (value === null || typeof value !== 'object') {
    return value
  }
  if (arrayIsArray(value)) {
    for (let i = 0; i < value.length; i++) {
      deepFreeze(value[i])
    }
  } else {
    const keys = objectKeys(value as Record<string, unknown>)
    for (let i = 0; i < keys.length; i++) {
      deepFreeze((value as Record<string, unknown>)[keys[i]])
    }
  }
  return objectFreeze(value)
}

function formatLogArgs(args: unknown[]): string {
  const parts: string[] = []
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]
    if (typeof arg === 'string') {
      parts.push(arg)
    } else if (arg instanceof errorCtor) {
      parts.push(arg.message || arg.name)
    } else {
      try {
        const serialized = Reflect.apply(jsonStringify, null, [arg])
        parts.push(serialized === undefined ? String(arg) : serialized)
      } catch {
        parts.push(String(arg))
      }
    }
  }
  const joined = parts.join(' ')
  return joined.length > MAX_LOG_CHARS ? joined.slice(0, MAX_LOG_CHARS) : joined
}

function decodeBase64(b64: string): Uint8Array {
  const bin = atobFn(b64)
  const out = new uint8ArrayCtor(bin.length)
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i)
  }
  return out
}

function encodeBase64(bytes: Uint8Array): string {
  let bin = ''
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    const slice = bytes.subarray(i, i + chunk)
    let part = ''
    for (let j = 0; j < slice.length; j++) {
      part += String.fromCharCode(slice[j])
    }
    bin += part
  }
  return btoaFn(bin)
}

function stripAnsi(text: string): string {
  // biome-ignore lint/suspicious/noControlCharactersInRegex: strip terminal color sequences from Deno errors
  return text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '')
}

function sanitizeMessage(text: string, nonce: string): string {
  let out = stripAnsi(text).replace(/data:application\/typescript[^\s)>\]]*/g, '<script>')
  out = out.replace(/file:\/\/\/[^\s:)]+/g, '<sandbox>')
  if (nonce.length > 0 && out.includes(nonce)) {
    out = out.split(nonce).join('[redacted]')
  }
  return out
}

function extractPosition(stack: string | undefined): { line: number; column: number } | null {
  if (!stack) {
    return null
  }
  const match = stack.match(/(?:data:application\/typescript[^:]*|<script>):(\d+):(\d+)/)
  if (!match) {
    return null
  }
  const line = Number.parseInt(match[1], 10)
  const column = Number.parseInt(match[2], 10)
  if (!Number.isFinite(line) || !Number.isFinite(column) || line <= 0 || column <= 0) {
    return null
  }
  return { line, column }
}

function classifyError(err: unknown): string {
  if (err instanceof SandboxRpcError) {
    return err.code
  }
  if (err && typeof err === 'object') {
    const name = (err as { name?: unknown }).name
    const msg = String((err as { message?: unknown }).message ?? '')
    if (name === 'SyntaxError' || msg.startsWith('SyntaxError:')) {
      return 'syntax_error'
    }
    if (
      msg.includes('Requires read access') ||
      msg.includes('Requires write access') ||
      msg.includes('Requires net access') ||
      msg.includes('Requires env access') ||
      msg.includes('Requires run access') ||
      msg.includes('Requires ffi access') ||
      msg.includes('Requires sys access') ||
      msg.includes('Requires import access')
    ) {
      return 'permission_denied'
    }
  }
  return 'runtime_error'
}

// Defense-in-depth global lockdown. OS user isolation, Landlock, --deny-*, and runner
// validation are the security boundary; data: WebAssembly modules and shared memory inside V8
// remain bounded by process/memory limits.
function lockDownGlobals(
  logFn: (level: 'debug' | 'info' | 'warn' | 'error', args: unknown[]) => void,
  ctx: Record<string, unknown>,
): void {
  const blocked = [
    'Deno',
    'Worker',
    'process',
    'WebAssembly',
    'SharedArrayBuffer',
    'fetch',
    'WebSocket',
    'EventSource',
    'localStorage',
    'sessionStorage',
    'caches',
    'BroadcastChannel',
    'alert',
    'confirm',
    'prompt',
    'close',
  ]
  for (let i = 0; i < blocked.length; i++) {
    try {
      objectDefineProperty(globalThis, blocked[i], {
        value: undefined,
        writable: false,
        configurable: false,
        enumerable: false,
      })
    } catch {
      // Some non-configurable host properties cannot be redefined.
    }
  }

  try {
    if (typeof navigator !== 'undefined' && navigator && 'gpu' in navigator) {
      objectDefineProperty(navigator, 'gpu', {
        value: undefined,
        writable: false,
        configurable: false,
        enumerable: false,
      })
    }
  } catch {
    // Ignore if navigator.gpu is non-configurable.
  }

  const sandboxConsole = objectFreeze({
    log: (...args: unknown[]) => logFn('info', args),
    info: (...args: unknown[]) => logFn('info', args),
    debug: (...args: unknown[]) => logFn('debug', args),
    warn: (...args: unknown[]) => logFn('warn', args),
    error: (...args: unknown[]) => logFn('error', args),
  })

  try {
    objectDefineProperty(globalThis, 'console', {
      value: sandboxConsole,
      writable: false,
      configurable: false,
      enumerable: true,
    })
  } catch {
    // Fallback if console is non-configurable.
  }

  objectDefineProperty(globalThis, 'ctx', {
    value: ctx,
    writable: false,
    configurable: false,
    enumerable: true,
  })
}

async function main(): Promise<void> {
  const readLine = createLineReader(denoStdin)
  const firstLine = await readLine()
  if (firstLine === null) {
    denoExit(1)
  }

  const init = Reflect.apply(jsonParse, null, [firstLine]) as InitMessage
  const nonce = String(init.nonce ?? '')
  const maxRows = init.limits?.max_rows ?? 10_000
  const maxResultBytes = init.limits?.max_result_bytes ?? 10 * 1024 * 1024

  let writeQueue: Promise<void> = promiseCtor.resolve()
  const sendFrame = (payload: Record<string, unknown>): Promise<void> => {
    const line = `${nonce} ${Reflect.apply(jsonStringify, null, [payload])}\n`
    const bytes = textEncoder.encode(line)
    writeQueue = writeQueue.then(() => writeAll(denoStdout, bytes))
    return writeQueue
  }

  const pending = new Map<number, PendingCall>()
  let nextId = 1

  const rpcCall = (
    method: 'fetch' | 'query',
    params: Record<string, unknown>,
  ): Promise<unknown> => {
    const id = nextId++
    return new promiseCtor((resolve, reject) => {
      Reflect.apply(mapProtoSet, pending, [id, { resolve, reject }])
      void sendFrame({ type: 'req', id, method, params }).catch((err) => {
        Reflect.apply(mapProtoDelete, pending, [id])
        reject(err instanceof errorCtor ? err : new errorCtor(String(err)))
      })
    })
  }

  void (async () => {
    try {
      while (true) {
        const line = await readLine()
        if (line === null) {
          break
        }
        if (line.length === 0) {
          continue
        }
        const msg = Reflect.apply(jsonParse, null, [line]) as RpcReply
        const entry = Reflect.apply(mapProtoGet, pending, [msg.id]) as PendingCall | undefined
        if (!entry) {
          continue
        }
        Reflect.apply(mapProtoDelete, pending, [msg.id])
        if (msg.error) {
          entry.reject(
            new SandboxRpcError(
              msg.error.code ?? 'runtime_error',
              msg.error.message ?? 'RPC error',
            ),
          )
        } else {
          entry.resolve(msg.result)
        }
      }
    } catch {
      // Stdin closed or invalid JSON from runner; reject pending calls below.
    }
    const entries = Array.from(Reflect.apply(mapProtoValues, pending, []) as Iterable<PendingCall>)
    pending.clear()
    for (let i = 0; i < entries.length; i++) {
      entries[i].reject(new SandboxRpcError('internal', 'runner channel closed'))
    }
  })()

  const emitLog = (level: 'debug' | 'info' | 'warn' | 'error', args: unknown[]): void => {
    void sendFrame({
      type: 'log',
      level,
      message: formatLogArgs(args),
    })
  }

  const logLevels = new Set(['debug', 'info', 'warn', 'error'])
  const ctx = objectFreeze({
    params: deepFreeze(init.params ?? objectCreate(null)),
    query: (name: string, params?: Record<string, unknown>) =>
      rpcCall('query', {
        name: String(name),
        params: params ?? {},
      }),
    fetch: async (
      url: string,
      options?: { method?: string; headers?: Record<string, string>; body?: string | Uint8Array },
    ) => {
      const reqParams: Record<string, unknown> = {
        url: String(url),
        method: options?.method ?? 'GET',
        headers: options?.headers ?? {},
      }
      if (options?.body !== undefined) {
        if (options.body instanceof uint8ArrayCtor) {
          reqParams.body_b64 = encodeBase64(options.body)
        } else {
          reqParams.body = String(options.body)
        }
      }
      const raw = (await rpcCall('fetch', reqParams)) as {
        status: number
        url: string
        headers: Record<string, string>
        body_b64: string
      }
      const bodyBytes = decodeBase64(raw.body_b64)
      const frozenHeaders = objectFreeze({ ...raw.headers })
      return objectFreeze({
        status: raw.status,
        ok: raw.status >= 200 && raw.status < 300,
        url: raw.url,
        headers: frozenHeaders,
        text: () => promiseCtor.resolve(textDecoder.decode(bodyBytes)),
        json: () =>
          promiseCtor.resolve(Reflect.apply(jsonParse, null, [textDecoder.decode(bodyBytes)])),
        bytes: () => promiseCtor.resolve(bodyBytes.slice()),
        arrayBuffer: () => promiseCtor.resolve(bodyBytes.slice().buffer),
      })
    },
    log: (...args: unknown[]) => {
      if (args.length >= 2 && typeof args[0] === 'string' && logLevels.has(args[0])) {
        emitLog(args[0] as 'debug' | 'info' | 'warn' | 'error', args.slice(1))
      } else {
        emitLog('info', args)
      }
    },
  })

  lockDownGlobals(emitLog, ctx)

  try {
    const moduleUrl = `data:application/typescript;charset=utf-8,${encodeUriComponent(init.code)}`
    const mod = await import(moduleUrl)
    let output: unknown
    if (typeof mod.default === 'function') {
      output = await mod.default(ctx)
    } else if (arrayIsArray(mod.default)) {
      output = mod.default
    } else {
      await sendFrame({
        type: 'error',
        code: 'invalid_return',
        message: 'script must export a default function returning an array of row objects',
      })
      await writeQueue
      denoExit(0)
    }

    if (!arrayIsArray(output)) {
      await sendFrame({
        type: 'error',
        code: 'invalid_return',
        message: 'script must return an array of row objects',
      })
      await writeQueue
      denoExit(0)
    }

    const rows = output as unknown[]
    let truncated = false
    let rowCount = 0
    let resultBytes = 0
    let batch: Record<string, unknown>[] = []
    let batchBytes = 0

    for (let i = 0; i < rows.length; i++) {
      if (rowCount >= maxRows) {
        truncated = true
        break
      }
      const item = rows[i]
      if (item === null || typeof item !== 'object' || arrayIsArray(item)) {
        await sendFrame({
          type: 'error',
          code: 'invalid_return',
          message: 'each returned row must be a JSON object',
        })
        await writeQueue
        denoExit(0)
      }
      const lineJson = Reflect.apply(jsonStringify, null, [item])
      if (typeof lineJson !== 'string') {
        await sendFrame({
          type: 'error',
          code: 'invalid_return',
          message: 'returned row is not JSON serializable',
        })
        await writeQueue
        denoExit(0)
      }
      const lineBytes = textEncoder.encode(lineJson).length + 1
      if (resultBytes + lineBytes > maxResultBytes) {
        truncated = true
        break
      }
      rowCount++
      resultBytes += lineBytes
      batch.push(item as Record<string, unknown>)
      batchBytes += lineBytes
      if (batch.length >= ROW_BATCH_SIZE || batchBytes >= ROW_BATCH_BYTES) {
        await sendFrame({ type: 'row_chunk', rows: batch })
        batch = []
        batchBytes = 0
      }
    }

    if (batch.length > 0) {
      await sendFrame({ type: 'row_chunk', rows: batch })
    }
    await sendFrame({ type: 'done', truncated })
    await writeQueue
    denoExit(0)
  } catch (err) {
    const rawMsg =
      err instanceof errorCtor
        ? err.message || err.name
        : typeof err === 'string'
          ? err
          : String(err)
    const stack = err instanceof errorCtor ? err.stack : undefined
    const pos = extractPosition(stack) ?? extractPosition(rawMsg)
    const code = classifyError(err)
    const message = sanitizeMessage(rawMsg, nonce)
    await sendFrame({
      type: 'error',
      code,
      message,
      line: pos?.line ?? null,
      column: pos?.column ?? null,
    })
    await writeQueue
    denoExit(0)
  }
}

void main()
