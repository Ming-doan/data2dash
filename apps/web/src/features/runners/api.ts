import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'

export type Runner = components['schemas']['Runner']
export type RunnerStatus = components['schemas']['RunnerStatus']
export type NewRunner = components['schemas']['NewRunner']
export type NewPairingCode = components['schemas']['NewPairingCode']
export type InstallGuide = components['schemas']['InstallGuide']

export async function listRunners(): Promise<Runner[]> {
  const { data, error, response } = await apiClient.GET('/api/v1/runners')
  if (data) return data
  throwApiError(response.status, error)
}

export async function getInstallGuide(): Promise<InstallGuide> {
  const { data, error, response } = await apiClient.GET('/api/v1/runners/install-guide')
  if (data) return data
  throwApiError(response.status, error)
}

export async function createRunner(name: string): Promise<NewRunner> {
  const { data, error, response } = await apiClient.POST('/api/v1/runners', { body: { name } })
  if (data) return data
  throwApiError(response.status, error)
}

export async function renameRunner(id: string, name: string): Promise<Runner> {
  const { data, error, response } = await apiClient.PATCH('/api/v1/runners/{id}', {
    params: { path: { id } },
    body: { name },
  })
  if (data) return data
  throwApiError(response.status, error)
}

export async function revokeRunner(id: string): Promise<void> {
  const { error, response } = await apiClient.DELETE('/api/v1/runners/{id}', {
    params: { path: { id } },
  })
  if (response.ok) return
  throwApiError(response.status, error)
}

export async function renewPairingCode(id: string): Promise<NewPairingCode> {
  const { data, error, response } = await apiClient.POST('/api/v1/runners/{id}/pairing-code', {
    params: { path: { id } },
  })
  if (data) return data
  throwApiError(response.status, error)
}
