import type { Connector, Field } from './api'

/** Descriptors like the ones of the runner, for tests. */
export function field(key: string, changes: Partial<Field> = {}): Field {
  return {
    key,
    label_key: `connectors.fields.${key}`,
    kind: 'text',
    group: 'connection',
    required: false,
    secret: false,
    destination: false,
    options: [],
    ...changes,
  }
}

const options = (...values: string[]) =>
  values.map((value) => ({ value, label_key: `connectors.tls.${value}` }))

export function connector(kind: string, changes: Partial<Connector> = {}): Connector {
  return {
    kind,
    display_name_key: `connectors.${kind}.name`,
    description_key: `connectors.${kind}.description`,
    category: 'database',
    dialect: null,
    hierarchy: 'database_schema_table',
    supports_preview: true,
    supports_query: true,
    fields: [],
    presets: [],
    connection_url: null,
    file_input: null,
    oauth: null,
    read_only_sql: null,
    ...changes,
  }
}

function serverFields(port: number, database: string | undefined, tls: string[]): Field[] {
  return [
    field('host', { required: true, destination: true }),
    field('port', {
      kind: 'number',
      required: true,
      destination: true,
      default_value: port,
      validation: { min: 1, max: 65_535, max_length: null, pattern: null },
    }),
    field('database', { destination: true, default_value: database }),
    field('username', { group: 'authentication', required: true }),
    field('password', {
      group: 'authentication',
      kind: 'password',
      required: true,
      secret: true,
    }),
    field('tls_mode', {
      group: 'tls',
      kind: 'select',
      required: true,
      destination: true,
      default_value: 'require',
      options: options(...tls),
    }),
  ]
}

export const postgres = connector('postgres', {
  fields: serverFields(5432, 'postgres', ['require', 'disable']),
  connection_url: { schemes: ['postgres', 'postgresql'], field: null },
  read_only_sql: 'CREATE ROLE data2dash_reader WITH LOGIN;',
})

export const mysql = connector('mysql', {
  fields: [
    field('connection_url', { kind: 'password' }),
    ...serverFields(3306, undefined, ['require', 'verify_full', 'disable']),
  ],
  connection_url: { schemes: ['mysql', 'mariadb'], field: 'connection_url' },
})

const fileId = field('file_id', { kind: 'file_path', required: true })

export const excel = connector('excel', {
  category: 'file',
  hierarchy: 'table_only',
  fields: [fileId],
  file_input: { extensions: ['xlsx'], tables: true, import_field: null },
})

export const sqlite = connector('sqlite', {
  hierarchy: 'table_only',
  fields: [{ ...fileId, required: false }, field('path')],
  file_input: { extensions: ['sqlite', 'sqlite3', 'db'], tables: false, import_field: 'path' },
})
