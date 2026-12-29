import { describe, expect, it } from 'vitest'
import { POSTGRES_READ_ONLY_ROLE_SQL } from './postgresSetup'
import { PostgresUrlError, parsePostgresUrl } from './postgresUrl'

describe('parsePostgresUrl', () => {
  it('separates password into secrets and keeps config free of credentials', () => {
    const parsed = parsePostgresUrl(
      'postgresql://analyst:s3cr%40t%2Fpass@db.example.com:5433/analytics?sslmode=require',
    )
    expect(parsed.config).toEqual({
      host: 'db.example.com',
      port: 5433,
      database: 'analytics',
      username: 'analyst',
      tls_mode: 'require',
    })
    expect(parsed.secrets).toEqual({ password: 's3cr@t/pass' })
    expect('password' in parsed.config).toBe(false)
    expect(JSON.stringify(parsed.config)).not.toContain('s3cr')
  })

  it('supports postgres:// scheme, Neon/Supabase verify-full, IPv6, and default port/db', () => {
    const neon = parsePostgresUrl(
      'postgres://neondb_owner:pw123@ep-cool-123.us-east-2.aws.neon.tech/neondb?sslmode=verify-full&channel_binding=require',
    )
    expect(neon.config).toEqual({
      host: 'ep-cool-123.us-east-2.aws.neon.tech',
      port: 5432,
      database: 'neondb',
      username: 'neondb_owner',
      tls_mode: 'require',
    })
    expect(neon.secrets).toEqual({ password: 'pw123' })

    const ipv6 = parsePostgresUrl('postgresql://reader:localpw@[::1]:5434?sslmode=disable')
    expect(ipv6.config).toEqual({
      host: '::1',
      port: 5434,
      database: 'reader',
      username: 'reader',
      tls_mode: 'disable',
    })
    expect(ipv6.secrets).toEqual({ password: 'localpw' })
  })

  it('decodes query parameters once with libpq semantics and rejects empty authority or host/port query overrides', () => {
    expect(
      parsePostgresUrl('postgresql://reader@db.example.com/analytics?password=ab%2541').secrets,
    ).toEqual({ password: 'ab%41' })

    expect(
      parsePostgresUrl('postgresql://reader@db.example.com/analytics?password=a%25b').secrets,
    ).toEqual({ password: 'a%b' })

    expect(
      parsePostgresUrl('postgresql://reader@db.example.com/analytics?password=a+b').secrets,
    ).toEqual({ password: 'a+b' })

    expect(() => parsePostgresUrl('postgresql:///mydb?user=x&password=pw')).toThrowError(
      PostgresUrlError,
    )
    try {
      parsePostgresUrl('postgresql:///mydb?user=x&password=pw')
    } catch (err) {
      expect((err as PostgresUrlError).code).toBe('missing_host')
    }

    for (const override of [
      'postgresql://reader:pw@db.example.com/analytics?host=evil.example.com',
      'postgresql://reader:pw@db.example.com/analytics?hostaddr=192.0.2.1',
      'postgresql://reader:pw@db.example.com/analytics?port=5433',
    ]) {
      try {
        parsePostgresUrl(override)
        expect.unreachable('expected unsupported_query_param')
      } catch (err) {
        expect(err).toBeInstanceOf(PostgresUrlError)
        expect((err as PostgresUrlError).code).toBe('unsupported_query_param')
      }
    }
  })

  it('never leaks pasted passwords or hosts into error messages', () => {
    const secretNeedle = 'TopSecretPassword999'
    const hostNeedle = 'secret-db.internal.example.com'

    const badCases = [
      `mysql://user:${secretNeedle}@${hostNeedle}:3306/db`,
      `postgresql://user:${secretNeedle}@${hostNeedle}:99999/db`,
      `postgresql://user:${secretNeedle}@${hostNeedle}:5432/db?sslmode=prefer`,
      `postgresql://user:${secretNeedle}@${hostNeedle}:5432/db?sslmode=verify-ca`,
      `postgresql://user:${secretNeedle}@${hostNeedle},other.example.com:5432/db`,
      `postgresql://user:${secretNeedle}@${hostNeedle}:5432/%ZZ`,
      `postgresql://user:${secretNeedle}@bad host name/db`,
      `postgresql:///mydb?user=u&password=${secretNeedle}`,
      `postgresql://u:${secretNeedle}@${hostNeedle}/db?host=other.example.com`,
    ]

    for (const raw of badCases) {
      let caught: unknown
      try {
        parsePostgresUrl(raw)
      } catch (err) {
        caught = err
      }
      expect(caught).toBeInstanceOf(PostgresUrlError)
      const msg = (caught as Error).message
      expect(msg).not.toContain(secretNeedle)
      expect(msg).not.toContain(hostNeedle)
    }
  })

  it('exposes the read-only role setup SQL with PostgreSQL 14 note', () => {
    expect(POSTGRES_READ_ONLY_ROLE_SQL).toContain('REVOKE CREATE ON SCHEMA public FROM PUBLIC;')
    expect(POSTGRES_READ_ONLY_ROLE_SQL).toContain('other non-owner roles')
    expect(POSTGRES_READ_ONLY_ROLE_SQL).toContain('GRANT SELECT ON ALL TABLES IN SCHEMA public')
  })
})
