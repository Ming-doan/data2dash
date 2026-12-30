import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'

type Schemas = components['schemas']

export type Connector = Schemas['ConnectorDescriptorDto']
export type Field = Schemas['FieldSpecDto']
export type Source = Schemas['Source']
export type SourceWarning = Schemas['SourceWarningDto']
export type TestResult = Schemas['TestSourceResult']
export type ConnectorErrorDetail = Schemas['ConnectorErrorDetailDto']
export type ImportFiles = Schemas['ImportFilesAnswer']
export type SelectionChoices = Schemas['SelectionChoices']
export type Selection = Schemas['UpdateSelection']
export type FileState = Schemas['FileState']
export type FileDetail = Schemas['FileDetail']
export type ReadOptions = Schemas['ReadOptions']
export type Preview = Schemas['Preview']
export type TablePreview = Schemas['TablePreview']
export type SheetHead = Schemas['SheetHead']
export type TableChoice = Schemas['TableChoice']
export type ColumnType = Schemas['ColumnType']
export type Envelope = Schemas['SealedSecretInput']
export type SourceOAuthConfig = Schemas['SourceOAuthConfig']
export type SourceOAuthAuthorize = Schemas['SourceOAuthAuthorize']
export type SourceOAuthProvider = Schemas['SourceOAuthProvider']

export type Config = Record<string, unknown>

interface Answer<T> {
  data?: T | undefined
  error?: unknown
  response: Response
}

function take<T>({ data, error, response }: Answer<T>): T {
  if (data !== undefined) return data
  throwApiError(response.status, error)
}

function check({ error, response }: Answer<unknown>): void {
  if (!response.ok) throwApiError(response.status, error)
}

const project = (project_id: string) => ({ params: { path: { project_id } } })
const source = (project_id: string, source_id: string) => ({
  params: { path: { project_id, source_id } },
})
const file = (project_id: string, file_id: string) => ({
  params: { path: { project_id, file_id } },
})

export async function listConnectors(projectId: string): Promise<Connector[]> {
  return take(await apiClient.GET('/api/v1/projects/{project_id}/connectors', project(projectId)))
}

export async function listSources(projectId: string): Promise<Source[]> {
  return take(await apiClient.GET('/api/v1/projects/{project_id}/sources', project(projectId)))
}

export async function getSource(projectId: string, sourceId: string): Promise<Source> {
  return take(
    await apiClient.GET(
      '/api/v1/projects/{project_id}/sources/{source_id}',
      source(projectId, sourceId),
    ),
  )
}

export async function testSource(
  projectId: string,
  body: Schemas['TestSourceInput'],
  signal: AbortSignal,
): Promise<TestResult> {
  return take(
    await apiClient.POST('/api/v1/projects/{project_id}/sources/test', {
      ...project(projectId),
      body,
      signal,
    }),
  )
}

export async function createSource(
  projectId: string,
  body: Schemas['CreateSource'],
): Promise<Source> {
  return take(
    await apiClient.POST('/api/v1/projects/{project_id}/sources', {
      ...project(projectId),
      body,
    }),
  )
}

export async function updateSource(
  projectId: string,
  sourceId: string,
  body: Schemas['UpdateSource'],
): Promise<Source> {
  return take(
    await apiClient.PATCH('/api/v1/projects/{project_id}/sources/{source_id}', {
      ...source(projectId, sourceId),
      body,
    }),
  )
}

export async function refreshSource(projectId: string, sourceId: string): Promise<void> {
  check(
    await apiClient.POST(
      '/api/v1/projects/{project_id}/sources/{source_id}/refresh',
      source(projectId, sourceId),
    ),
  )
}

export async function getSelectionChoices(
  projectId: string,
  sourceId: string,
): Promise<SelectionChoices> {
  return take(
    await apiClient.GET(
      '/api/v1/projects/{project_id}/sources/{source_id}/selection',
      source(projectId, sourceId),
    ),
  )
}

export async function saveSelection(
  projectId: string,
  sourceId: string,
  body: Selection,
): Promise<void> {
  check(
    await apiClient.PUT('/api/v1/projects/{project_id}/sources/{source_id}/selection', {
      ...source(projectId, sourceId),
      body,
    }),
  )
}

export async function listImportFiles(projectId: string): Promise<ImportFiles> {
  return take(await apiClient.GET('/api/v1/projects/{project_id}/import-files', project(projectId)))
}

export async function getFile(
  projectId: string,
  fileId: string,
  signal?: AbortSignal,
): Promise<FileDetail> {
  return take(
    await apiClient.GET('/api/v1/projects/{project_id}/files/{file_id}', {
      ...file(projectId, fileId),
      signal: signal ?? null,
    }),
  )
}

export async function previewFile(
  projectId: string,
  fileId: string,
  options: ReadOptions,
  signal?: AbortSignal,
): Promise<void> {
  check(
    await apiClient.POST('/api/v1/projects/{project_id}/files/{file_id}/preview', {
      ...file(projectId, fileId),
      body: { options },
      signal: signal ?? null,
    }),
  )
}

export async function importFile(
  projectId: string,
  fileId: string,
  options: ReadOptions,
): Promise<void> {
  check(
    await apiClient.POST('/api/v1/projects/{project_id}/files/{file_id}/import', {
      ...file(projectId, fileId),
      body: { options },
    }),
  )
}

export async function deleteFile(projectId: string, fileId: string): Promise<void> {
  check(
    await apiClient.DELETE(
      '/api/v1/projects/{project_id}/files/{file_id}',
      file(projectId, fileId),
    ),
  )
}

export async function getSourceOAuthConfig(
  projectId: string,
  provider: string,
): Promise<SourceOAuthConfig> {
  return take(
    await apiClient.GET('/api/v1/projects/{project_id}/sources/oauth/{provider}', {
      params: { path: { project_id: projectId, provider: provider as SourceOAuthProvider } },
    }),
  )
}

export async function startSourceOAuth(
  projectId: string,
  provider: string,
  body: Schemas['StartSourceOAuth'],
): Promise<SourceOAuthAuthorize> {
  return take(
    await apiClient.POST('/api/v1/projects/{project_id}/sources/oauth/{provider}/start', {
      params: { path: { project_id: projectId, provider: provider as SourceOAuthProvider } },
      body,
    }),
  )
}
