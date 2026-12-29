import { describe, expect, it } from 'vitest'
import {
  ConnectionUrlError,
  holdsPassword,
  parseConnectionUrl,
  removePassword,
} from './connectionUrl'
import { mysql, postgres } from './testConnectors'

const parse = (url: string) => parseConnectionUrl(url, ['postgres', 'postgresql'], postgres.fields)

function problem(url: string): string {
  try {
    parse(url)
  } catch (error) {
    expect(error).toBeInstanceOf(ConnectionUrlError)
    return (error as ConnectionUrlError).code
  }
  throw new Error('the address was accepted')
}

describe('parseConnectionUrl', () => {
  it('gives the password apart from the values of the form', () => {
    const parsed = parse(
      'postgresql://analyst:s3cr%40t%2Fpass@db.example.com:5433/analytics?sslmode=require',
    )
    expect(parsed.values).toEqual({
      host: 'db.example.com',
      port: '5433',
      database: 'analytics',
      username: 'analyst',
      tls_mode: 'require',
    })
    expect(parsed.password).toBe('s3cr@t/pass')
    expect(JSON.stringify(parsed.values)).not.toContain('s3cr')
  })

  it('reads verify-full, IPv6 and fills the defaults of the fields', () => {
    const neon = parse(
      'postgres://owner:pw123@db.example.com/neondb?sslmode=verify-full&channel_binding=require',
    )
    expect(neon.values.tls_mode).toBe('require')
    expect(neon.values.port).toBe('5432')

    const ipv6 = parse('postgresql://reader:localpw@[::1]:5434?sslmode=disable')
    expect(ipv6.values).toEqual({
      host: '::1',
      port: '5434',
      database: 'postgres',
      username: 'reader',
      tls_mode: 'disable',
    })
    expect(ipv6.password).toBe('localpw')
  })

  it('maps the TLS modes of MySQL to the options of its field', () => {
    const read = (mode: string) =>
      parseConnectionUrl(
        `mariadb://reader@db.example.com/shop?ssl-mode=${mode}`,
        ['mysql', 'mariadb'],
        mysql.fields,
      ).values
    expect(read('REQUIRED').tls_mode).toBe('require')
    expect(read('VERIFY_IDENTITY').tls_mode).toBe('verify_full')
    expect(read('DISABLED').tls_mode).toBe('disable')
    expect(read('REQUIRED').port).toBe('3306')
  })

  it('decodes each part once, and `+` stays `+`', () => {
    const password = (query: string) =>
      parse(`postgresql://reader@db.example.com/analytics?password=${query}`).password
    expect(password('ab%2541')).toBe('ab%41')
    expect(password('a%25b')).toBe('a%b')
    expect(password('a+b')).toBe('a+b')
  })

  it('says what is wrong with an address', () => {
    expect(problem('mysql://u@db.example.com/x')).toBe('unsupported_scheme')
    expect(problem('postgresql:///mydb?user=x&password=pw')).toBe('missing_host')
    expect(problem('postgresql://db.example.com/x')).toBe('missing_username')
    expect(problem('postgresql://u@db.example.com:99999/x')).toBe('invalid_port')
    expect(problem('postgresql://u@a.example.com,b.example.com/x')).toBe('multiple_hosts')
    expect(problem('postgresql://u@db.example.com/x?sslmode=verify-ca')).toBe(
      'unsupported_tls_mode',
    )
    expect(problem('postgresql://u@db.example.com/%ZZ')).toBe('invalid_encoding')
    // A password that was not percent-encoded must not end up as a host or a port.
    expect(problem('postgresql://u:12#34@db.example.com/x')).toBe('invalid_url')
    for (const override of ['host=other.example.com', 'hostaddr=192.0.2.1', 'port=5433']) {
      expect(problem(`postgresql://u:pw@db.example.com/x?${override}`)).toBe(
        'unsupported_query_param',
      )
    }
  })

  it('never names a password or a host in an error', () => {
    const secret = 'TopSecretPassword999'
    const host = 'secret-db.example.com'
    for (const raw of [
      `mysql://user:${secret}@${host}:3306/db`,
      `postgresql://user:${secret}@${host}:99999/db`,
      `postgresql://user:${secret}@${host},other.example.com:5432/db`,
      `postgresql://user:${secret}@${host}:5432/%ZZ`,
      `postgresql:///mydb?user=u&password=${secret}`,
    ]) {
      let message = ''
      try {
        parse(raw)
      } catch (error) {
        message = (error as Error).message
      }
      expect(message).not.toBe('')
      expect(message).not.toContain(secret)
      expect(message).not.toContain(host)
    }
  })
})

describe('removePassword', () => {
  it('takes the password out of every kind of address', () => {
    expect(removePassword('postgres://u:pa55@db.example.com/x')).toBe(
      'postgres://u@db.example.com/x',
    )
    expect(removePassword('postgres://u:p@ss/w#rd@db.example.com/x')).toBe(
      'postgres://u@db.example.com/x',
    )
    expect(removePassword('postgres://u@db.example.com/x?password=pa55&sslmode=require')).toBe(
      'postgres://u@db.example.com/x?password=&sslmode=require',
    )
    expect(removePassword("host=db.example.com password='pa 55' user=u")).toBe(
      'host=db.example.com password= user=u',
    )
    expect(removePassword('u:pa55@db.example.com')).toBe('u@db.example.com')
  })

  it('leaves an address without a password as it is', () => {
    for (const plain of [
      'postgres://u@db.example.com:5432/x',
      'postgres://db.example.com:5432/x',
      'postgres://u@[::1]:5432/x',
    ]) {
      expect(removePassword(plain)).toBe(plain)
    }
  })
})

describe('holdsPassword', () => {
  it('finds a password in a field that the server would see', () => {
    expect(holdsPassword('postgres://u:pa55@db.example.com/x')).toBe(true)
    expect(holdsPassword('u:pa55@db.example.com')).toBe(true)
    expect(holdsPassword('host=x password=pa55')).toBe(true)
    expect(holdsPassword('db.example.com')).toBe(false)
    expect(holdsPassword('admin@example.com')).toBe(false)
    expect(holdsPassword('-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----')).toBe(
      false,
    )
  })
})
