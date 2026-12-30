import type { Selection, SelectionChoices } from '../api'

/** A table by its names, which stay the same when the list is read again. */
export interface TableItem {
  id: string
  key: string
  schemaId: string
  name: string
  kind: string
  search: string
}

export interface SchemaItem {
  id: string
  /** Empty for a database without schemas. */
  name: string
  tables: TableItem[]
}

export type TreeRow =
  | { type: 'schema'; key: string; schema: SchemaItem; shown: TableItem[] }
  | { type: 'table'; key: string; table: TableItem }

export function buildSchemas(choices: SelectionChoices): SchemaItem[] {
  const databases = new Set(choices.schemas.map((schema) => schema.database_name))
  const schemas = new Map(
    choices.schemas.map((schema) => {
      const parts = [databases.size > 1 ? schema.database_name : '', schema.schema_name]
      return [
        schema.id,
        { id: schema.id, name: parts.filter(Boolean).join('.'), tables: [] } as SchemaItem,
      ]
    }),
  )
  for (const table of choices.tables) {
    const schema = schemas.get(table.schema_id)
    if (!schema) continue
    schema.tables.push({
      id: table.id,
      key: JSON.stringify([schema.name, table.name]),
      schemaId: schema.id,
      name: table.name,
      kind: table.kind,
      search: `${schema.name}.${table.name}`.toLowerCase(),
    })
  }
  return [...schemas.values()].filter((schema) => schema.tables.length > 0)
}

/** The rows of the list. A search shows the matching tables with their schema, open. */
export function visibleRows(
  schemas: readonly SchemaItem[],
  search: string,
  closed: ReadonlySet<string>,
): TreeRow[] {
  const wanted = search.trim().toLowerCase()
  const rows: TreeRow[] = []
  for (const schema of schemas) {
    const shown = wanted
      ? schema.tables.filter((table) => table.search.includes(wanted))
      : schema.tables
    if (shown.length === 0) continue
    // A database without schemas has only its tables.
    if (schema.name !== '') rows.push({ type: 'schema', key: schema.id, schema, shown })
    if (!wanted && closed.has(schema.id)) continue
    for (const table of shown) rows.push({ type: 'table', key: table.id, table })
  }
  return rows
}

export function chosenCount(schemas: readonly SchemaItem[], excluded: ReadonlySet<string>) {
  let chosen = 0
  let total = 0
  for (const schema of schemas) {
    for (const table of schema.tables) {
      total += 1
      if (!excluded.has(table.key)) chosen += 1
    }
  }
  return { chosen, total }
}

/** Nothing when every table is chosen, because then there is nothing to leave out. */
export function selectionOf(
  schemas: readonly SchemaItem[],
  excluded: ReadonlySet<string>,
): Selection | undefined {
  const selection = { schema_ids: [] as string[], table_ids: [] as string[] }
  let all = true
  for (const schema of schemas) {
    const chosen = schema.tables.filter((table) => !excluded.has(table.key))
    if (chosen.length === schema.tables.length) selection.schema_ids.push(schema.id)
    else {
      all = false
      for (const table of chosen) selection.table_ids.push(table.id)
    }
  }
  return all ? undefined : selection
}
