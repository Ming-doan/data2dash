import { apiClient, throwApiError } from '../../api/client'
import type { components } from '../../api/schema.d'

export type RunnerAgent = components['schemas']['RunnerAgent']

/** Asks the runner about its AI program. The server keeps nothing of the answer. */
export async function getRunnerAgent(id: string): Promise<RunnerAgent> {
  const { data, error, response } = await apiClient.GET('/api/v1/runners/{id}/agent', {
    params: { path: { id } },
  })
  if (data) return data
  throwApiError(response.status, error)
}
