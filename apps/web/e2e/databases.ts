import { execFileSync } from 'node:child_process'

/** A throwaway database in a container of its own, which is removed with its volume. */
export interface Database {
  port: number
  /** Runs statements as the administrator of the database. */
  sql: (statements: string) => void
  remove: () => void
}

interface Engine {
  image: string
  port: number
  environment: string[]
  /** The program of the container that runs statements from its input. */
  client: string[]
  ready: string[]
}

export const PASSWORD = 'e2e-admin-password'

export const ENGINES = {
  postgres: {
    image: 'postgres:18-alpine',
    port: 5432,
    environment: [`POSTGRES_PASSWORD=${PASSWORD}`, 'POSTGRES_DB=shop'],
    client: ['psql', '-v', 'ON_ERROR_STOP=1', '-U', 'postgres', '-d', 'shop'],
    // Over TCP, so that the first start, which has none, does not count.
    ready: ['pg_isready', '-h', '127.0.0.1', '-U', 'postgres'],
  },
  mariadb: {
    image: 'mariadb:12.3',
    port: 3306,
    environment: [`MARIADB_ROOT_PASSWORD=${PASSWORD}`, 'MARIADB_DATABASE=shop'],
    client: ['mariadb', `-p${PASSWORD}`, 'shop'],
    ready: ['mariadb-admin', 'ping', '-h', '127.0.0.1', `-p${PASSWORD}`],
  },
  mysql: {
    image: 'mysql:8.0',
    port: 3306,
    environment: [`MYSQL_ROOT_PASSWORD=${PASSWORD}`, 'MYSQL_DATABASE=shop'],
    client: ['mysql', `-p${PASSWORD}`, 'shop'],
    ready: ['mysqladmin', 'ping', '-h', '127.0.0.1', `-p${PASSWORD}`],
  },
} satisfies Record<string, Engine>

const docker = (args: string[], input?: string) =>
  execFileSync('docker', args, {
    input,
    encoding: 'utf8',
    stdio: ['pipe', 'pipe', 'pipe'],
  })

export async function startDatabase(engine: Engine): Promise<Database> {
  const wanted = process.env.D2D_E2E_DB_PORT ?? ''
  const id = docker([
    'run',
    '--detach',
    '--rm',
    '--memory=1g',
    '--publish',
    `127.0.0.1:${wanted}:${engine.port}`,
    ...engine.environment.flatMap((variable) => ['--env', variable]),
    engine.image,
  ]).trim()
  const remove = () => {
    docker(['rm', '--force', '--volumes', id])
  }

  try {
    const port = Number(
      docker(['port', id, String(engine.port)])
        .split(':')
        .pop(),
    )
    const deadline = Date.now() + 120_000
    for (;;) {
      try {
        docker(['exec', id, ...engine.ready])
        break
      } catch (error) {
        if (Date.now() > deadline) throw error
        await new Promise((resolve) => setTimeout(resolve, 500))
      }
    }
    return {
      port,
      sql: (statements) => {
        docker(['exec', '--interactive', id, ...engine.client], statements)
      },
      remove,
    }
  } catch (error) {
    remove()
    throw error
  }
}
