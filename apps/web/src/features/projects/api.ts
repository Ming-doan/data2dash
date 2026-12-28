import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'

export type Project = components['schemas']['Project']
export type CreateProjectInput = components['schemas']['CreateProject']
export type UpdateProjectInput = components['schemas']['UpdateProject']

export async function listProjects(signal?: AbortSignal): Promise<Project[]> {
  const { data, error, response } = await apiClient.GET(
    '/api/v1/projects',
    signal ? { signal } : undefined,
  )
  if (data) return data
  throwApiError(response.status, error)
}

export async function createProject(body: CreateProjectInput): Promise<Project> {
  const { data, error, response } = await apiClient.POST('/api/v1/projects', { body })
  if (data) return data
  throwApiError(response.status, error)
}

export async function getProject(id: string, signal?: AbortSignal): Promise<Project> {
  const { data, error, response } = await apiClient.GET('/api/v1/projects/{id}', {
    params: { path: { id } },
    ...(signal ? { signal } : {}),
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function updateProject(id: string, body: UpdateProjectInput): Promise<Project> {
  const { data, error, response } = await apiClient.PATCH('/api/v1/projects/{id}', {
    params: { path: { id } },
    body,
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function deleteProject(id: string, confirmName: string): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/projects/{id}', {
    params: { path: { id } },
    body: { confirm_name: confirmName },
  })
  if (response.ok) return
  throwApiError(response.status, error)
}
