import { apiClient, throwApiError } from '../../../api/client'
import type { components } from '../../../api/schema.d'

type Schemas = components['schemas']

export type CatalogSchema = Schemas['CatalogSchema']
export type CatalogTable = Schemas['CatalogTable']
export type CatalogColumn = Schemas['CatalogColumn']
export type CatalogSearch = Schemas['CatalogSearch']
export type CatalogMatch = Schemas['CatalogMatch']
export type RowsPage = Schemas['RowsPage']
export type RowsRequest = Schemas['RowsRequest']

/** The most that the server gives in one answer. */
const TABLES_AT_ONCE = 500

interface Answer<T> {
  data?: T | undefined
  error?: unknown
  response: Response
}

function take<T>({ data, error, response }: Answer<T>): T {
  if (data !== undefined) return data
  throwApiError(response.status, error)
}

export async function listSchemas(projectId: string, sourceId: string): Promise<CatalogSchema[]> {
  return take(
    await apiClient.GET('/api/v1/projects/{project_id}/sources/{source_id}/schemas', {
      params: { path: { project_id: projectId, source_id: sourceId } },
    }),
  )
}

export async function listTables(
  projectId: string,
  sourceId: string,
  schemaId: string,
): Promise<CatalogTable[]> {
  const tables: CatalogTable[] = []
  for (;;) {
    const next = take(
      await apiClient.GET('/api/v1/projects/{project_id}/sources/{source_id}/tables', {
        params: {
          path: { project_id: projectId, source_id: sourceId },
          query: { schema_id: schemaId, limit: TABLES_AT_ONCE, offset: tables.length },
        },
      }),
    )
    tables.push(...next)
    if (next.length < TABLES_AT_ONCE) return tables
  }
}

export async function getTable(
  projectId: string,
  sourceId: string,
  tableId: string,
): Promise<CatalogTable> {
  return take(
    await apiClient.GET('/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}', {
      params: { path: { project_id: projectId, source_id: sourceId, table_id: tableId } },
    }),
  )
}

export async function listColumns(
  projectId: string,
  sourceId: string,
  tableId: string,
): Promise<CatalogColumn[]> {
  return take(
    await apiClient.GET(
      '/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns',
      { params: { path: { project_id: projectId, source_id: sourceId, table_id: tableId } } },
    ),
  )
}

export async function searchCatalog(
  projectId: string,
  search: string,
  signal: AbortSignal,
): Promise<CatalogSearch> {
  return take(
    await apiClient.GET('/api/v1/projects/{project_id}/catalog-search', {
      params: { path: { project_id: projectId }, query: { search } },
      signal,
    }),
  )
}

export async function readRows(
  projectId: string,
  sourceId: string,
  tableId: string,
  body: RowsRequest,
  signal: AbortSignal,
): Promise<RowsPage> {
  return take(
    await apiClient.POST(
      '/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows',
      {
        params: { path: { project_id: projectId, source_id: sourceId, table_id: tableId } },
        body,
        signal,
      },
    ),
  )
}
