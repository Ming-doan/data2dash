import type { TreeNode } from '../../../components'
import type { Source } from '../api'
import type { CatalogColumn, CatalogMatch, CatalogSchema, CatalogTable } from './api'

export type Loaded<T> =
  { status: 'loading' } | { status: 'error'; message: string } | { status: 'ready'; data: T }

export type Children =
  | { kind: 'schemas'; schemas: CatalogSchema[]; tables: CatalogTable[] | undefined }
  | { kind: 'tables'; tables: CatalogTable[] }
  | { kind: 'columns'; columns: CatalogColumn[] }

export interface NodeTexts {
  noTables: string
  noColumns: string
  retry: (message: string) => string
}

/** What a node of the tree stands for, read back from its ID. */
export interface NodeRef {
  kind: 'source' | 'schema' | 'table' | 'column' | 'retry' | 'empty'
  sourceId: string
  id: string
  /** Of a column: its table. */
  tableId?: string | undefined
}

export const nodeId = {
  source: (sourceId: string) => `source:${sourceId}`,
  schema: (sourceId: string, schemaId: string) => `schema:${sourceId}:${schemaId}`,
  table: (sourceId: string, tableId: string) => `table:${sourceId}:${tableId}`,
  column: (sourceId: string, tableId: string, columnId: string) =>
    `column:${sourceId}:${tableId}:${columnId}`,
}

export function parseNodeId(value: string): NodeRef {
  const [kind = '', sourceId = '', first = '', second] = value.split(':')
  if (kind === 'retry' || kind === 'empty') {
    return { kind, sourceId: '', id: value.slice(kind.length + 1) }
  }
  if (kind === 'column') return { kind, sourceId, id: second ?? '', tableId: first }
  if (kind === 'source') return { kind, sourceId, id: sourceId }
  return { kind: kind === 'schema' ? 'schema' : 'table', sourceId, id: first }
}

/** A source without named schemas shows its tables directly. */
export function isUnnamed(schemas: CatalogSchema[]): boolean {
  const [only] = schemas
  return schemas.length === 1 && !only?.database_name && !only?.schema_name
}

function schemaLabel(schema: CatalogSchema, all: CatalogSchema[]): string {
  const { database_name: database, schema_name: name } = schema
  if (!name) return database
  const twice = all.filter((other) => other.schema_name === name).length > 1
  return twice && database ? `${database}.${name}` : name
}

export function buildNodes(
  sources: Source[],
  loaded: ReadonlyMap<string, Loaded<Children>>,
  texts: NodeTexts,
): TreeNode[] {
  const message = (kind: 'retry' | 'empty', parent: string, label: string): TreeNode => ({
    id: `${kind}:${parent}`,
    label,
    kind: 'item',
    disabled: kind === 'empty',
  })

  const node = (
    base: TreeNode,
    children: (data: Children) => TreeNode[] | undefined,
    empty: string,
  ): TreeNode => {
    const state = loaded.get(base.id)
    if (!state) return { ...base, hasChildren: true }
    if (state.status === 'loading') return { ...base, hasChildren: true, loading: true }
    if (state.status === 'error') {
      const retry = message('retry', base.id, texts.retry(state.message))
      return { ...base, hasChildren: true, children: [retry] }
    }
    const found = children(state.data) ?? []
    return {
      ...base,
      hasChildren: true,
      children: found.length > 0 ? found : [message('empty', base.id, empty)],
    }
  }

  const table = (sourceId: string, item: CatalogTable): TreeNode =>
    node(
      { id: nodeId.table(sourceId, item.id), label: item.name, kind: 'table' },
      (data) =>
        data.kind === 'columns'
          ? data.columns.map((column) => ({
              id: nodeId.column(sourceId, item.id, column.id),
              label: column.name,
              meta: column.data_type,
              kind: 'column' as const,
            }))
          : undefined,
      texts.noColumns,
    )

  return sources.map((source) =>
    node(
      { id: nodeId.source(source.id), label: source.name, kind: 'source' },
      (data) => {
        if (data.kind !== 'schemas') return undefined
        if (data.tables) return data.tables.map((item) => table(source.id, item))
        return data.schemas.map((schema) =>
          node(
            {
              id: nodeId.schema(source.id, schema.id),
              label: schemaLabel(schema, data.schemas),
              kind: 'schema',
            },
            (inner) =>
              inner.kind === 'tables'
                ? inner.tables.map((item) => table(source.id, item))
                : undefined,
            texts.noTables,
          ),
        )
      },
      texts.noTables,
    ),
  )
}

interface Branch {
  node: TreeNode
  children: Map<string, Branch>
}

/** The matches of a search as a tree, in the order of the sources. */
export function buildSearchNodes(sources: Source[], matches: CatalogMatch[]): TreeNode[] {
  const roots = new Map<string, Branch>()
  const branch = (level: Map<string, Branch>, node: TreeNode): Branch => {
    const found = level.get(node.id)
    if (found) return found
    const made = { node, children: new Map<string, Branch>() }
    level.set(node.id, made)
    return made
  }

  for (const match of matches) {
    const source = sources.find((item) => item.id === match.source_id)
    if (!source) continue
    let level = branch(roots, {
      id: nodeId.source(source.id),
      label: source.name,
      kind: 'source',
    }).children
    const schema = match.schema_name || match.database_name
    if (schema) {
      level = branch(level, {
        id: nodeId.schema(source.id, match.schema_id),
        label: schema,
        kind: 'schema',
      }).children
    }
    const table = branch(level, {
      id: nodeId.table(source.id, match.table_id),
      label: match.table_name,
      kind: 'table',
    })
    if (match.column_id && match.column_name) {
      branch(table.children, {
        id: nodeId.column(source.id, match.table_id, match.column_id),
        label: match.column_name,
        kind: 'column',
      })
    }
  }

  const finish = (level: Map<string, Branch>): TreeNode[] =>
    [...level.values()].map(({ node, children }) =>
      children.size > 0 ? { ...node, children: finish(children) } : node,
    )
  return finish(roots)
}

export function parentIds(nodes: readonly TreeNode[]): string[] {
  return nodes.flatMap((node) => (node.children ? [node.id, ...parentIds(node.children)] : []))
}
