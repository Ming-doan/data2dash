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

async function waitForReady(
  url: string,
  child: ChildProcess,
  getLogs: () => string,
): Promise<void> {
  const deadline = Date.now() + 15_000
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`data2dash-server exited early (${child.exitCode}):\n${getLogs()}`)
    }
    try {
      const res = await fetch(`${url}/readyz`)
      if (res.ok) return
    } catch {
      // Server is still binding.
    }
    await new Promise((r) => setTimeout(r, 100))
  }
  throw new Error(`Timed out waiting for ${url}/readyz:\n${getLogs()}`)
}

export async function startServer(options?: { port?: number }): Promise<RunningServer> {
  const requestedPort =
    options?.port ?? (process.env.D2D_E2E_PORT ? Number(process.env.D2D_E2E_PORT) : undefined)
  const port = options?.port ?? (await reserveFreePort(requestedPort))
  const url = `http://127.0.0.1:${port}`
  const binary = findServerBinary()
  const databaseUrl =
    process.env.D2D_DATABASE_URL ??
    process.env.DATABASE_URL ??
    'postgres://data2dash:local-dev-only@127.0.0.1:5432/data2dash'

  const logs: string[] = []
  const child = spawn(binary, [], {
    cwd: repoRoot,
    env: {
      ...process.env,
      D2D_DATABASE_URL: databaseUrl,
      D2D_LISTEN_ADDR: `127.0.0.1:${port}`,
      D2D_PUBLIC_URL: url,
      D2D_WEB_DIR: join(webDir, 'dist'),
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  })

  child.stdout.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))
  child.stderr.on('data', (chunk: Buffer) => logs.push(chunk.toString('utf8')))

  const stop = () =>
    new Promise<void>((resolveStop) => {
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

  try {
    await waitForReady(url, child, () => logs.join(''))
    return { port, url, stop }
  } catch (error) {
    await stop()
    throw error
  }
}
