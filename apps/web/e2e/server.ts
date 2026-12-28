import { type ChildProcess, spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import net from 'node:net'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const e2eDir = dirname(fileURLToPath(import.meta.url))
const webDir = resolve(e2eDir, '..')
const repoRoot = resolve(webDir, '../..')

export interface RunningServer {
  port: number
  url: string
  stop: () => Promise<void>
}

function findServerBinary(): string {
  const fromEnv = process.env.D2D_SERVER_BIN
  if (fromEnv && existsSync(fromEnv)) return fromEnv
  const debugBin = join(repoRoot, 'target/debug/data2dash-server')
  if (existsSync(debugBin)) return debugBin
  const releaseBin = join(repoRoot, 'target/release/data2dash-server')
  if (existsSync(releaseBin)) return releaseBin
  throw new Error(
    'data2dash-server binary not found. Run `cargo build --locked -p data2dash-server` first.',
  )
}

function reserveFreePort(preferredPort?: number): Promise<number> {
  return new Promise((resolvePort, reject) => {
    const server = net.createServer()
    server.unref()
    server.on('error', reject)
    server.listen(preferredPort ?? 0, '127.0.0.1', () => {
      const address = server.address()
      if (!address || typeof address === 'string') {
        server.close(() => reject(new Error('Could not resolve bound port')))
        return
      }
      const { port } = address
      server.close((err) => {
        if (err) reject(err)
        else resolvePort(port)
      })
    })
  })
}

async function waitForHttp(url: string, child: ChildProcess, getLogs: () => string): Promise<void> {
  const deadline = Date.now() + 20_000
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`Process exited early (${child.exitCode}):\n${getLogs()}`)
    }
    try {
      const res = await fetch(url)
      if (res.ok) return
    } catch {
      // Process is still starting up.
    }
    await new Promise((r) => setTimeout(r, 100))
  }
  throw new Error(`Timed out waiting for ${url}:\n${getLogs()}`)
}

function stopProcess(child: ChildProcess): Promise<void> {
  return new Promise<void>((resolveStop) => {
    if (child.exitCode !== null) {
      resolveStop()
      return
    }
    const killTimer = setTimeout(() => {
      child.kill('SIGKILL')
    }, 10_000)
    child.once('exit', () => {
      clearTimeout(killTimer)
      resolveStop()
    })
    child.kill('SIGTERM')
  })
}

export async function startServer(options?: {
  port?: number
  publicOrigin?: string
  serveWebDir?: boolean
}): Promise<RunningServer> {
  const requestedPort =
    options?.port ?? (process.env.D2D_E2E_PORT ? Number(process.env.D2D_E2E_PORT) : undefined)
  const port = options?.port ?? (await reserveFreePort(requestedPort))
  const url = `http://127.0.0.1:${port}`
  const binary = findServerBinary()
  const databaseUrl =
    process.env.D2D_DATABASE_URL ??
    process.env.DATABASE_URL ??
    'postgres://data2dash:local-dev-only@127.0.0.1:5432/data2dash'

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    D2D_DATABASE_URL: databaseUrl,
    D2D_LISTEN_ADDR: `127.0.0.1:${port}`,
    D2D_PUBLIC_URL: options?.publicOrigin ?? url,
    // Email goes to Mailpit, which `just test-e2e` starts.
    D2D_SMTP_HOST: '127.0.0.1',
    D2D_SMTP_PORT: process.env.D2D_SMTP_PORT ?? '1025',
    D2D_SMTP_TLS: 'none',
    D2D_SMTP_FROM: 'no-reply@example.com',
    D2D_SIGNUP: 'open',
  }
  if (options?.serveWebDir ?? true) {
    env.D2D_WEB_DIR = join(webDir, 'dist')
  } else {
    delete env.D2D_WEB_DIR
  }

  const logs: string[] = []
  const child = spawn(binary, [], {
    cwd: repoRoot,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  })

  child.stdout.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))
  child.stderr.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))

  const stop = () => stopProcess(child)

  try {
    await waitForHttp(`${url}/readyz`, child, () => logs.join(''))
    return { port, url, stop }
  } catch (error) {
    await stop()
    throw error
  }
}

export async function startViteDevServer(): Promise<RunningServer> {
  const vitePort = await reserveFreePort(
    process.env.D2D_E2E_VITE_PORT ? Number(process.env.D2D_E2E_VITE_PORT) : undefined,
  )
  const viteUrl = `http://127.0.0.1:${vitePort}`
  const backend = await startServer({
    port: await reserveFreePort(
      process.env.D2D_E2E_PORT ? Number(process.env.D2D_E2E_PORT) : undefined,
    ),
    publicOrigin: viteUrl,
    serveWebDir: false,
  })

  const logs: string[] = []
  const viteBin = join(webDir, 'node_modules/.bin/vite')
  const child = spawn(viteBin, ['--host', '127.0.0.1', '--port', String(vitePort)], {
    cwd: webDir,
    env: {
      ...process.env,
      D2D_PUBLIC_URL: viteUrl,
      D2D_LISTEN_ADDR: `127.0.0.1:${backend.port}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  })

  child.stdout.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))
  child.stderr.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))

  const stop = async () => {
    await stopProcess(child)
    await backend.stop()
  }

  try {
    await waitForHttp(viteUrl, child, () => logs.join(''))
    return { port: vitePort, url: viteUrl, stop }
  } catch (error) {
    await stop()
    throw error
  }
}
