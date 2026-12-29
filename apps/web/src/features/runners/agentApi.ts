import { apiClient, throwApiError } from '../../api/client'
import { ApiRequestError, isApiErrorBody } from '../../api/errors'
import type { components } from '../../api/schema.d'

export type RunnerAgent = components['schemas']['RunnerAgent']

/** The details of a refusal by a rate limit. */
export interface RateLimit {
  retry_after_seconds?: number | undefined
}

/** Asks the runner about its AI program. The server keeps nothing of the answer. */
export async function getRunnerAgent(id: string): Promise<RunnerAgent> {
  const { data, error, response } = await apiClient.GET('/api/v1/runners/{id}/agent', {
    params: { path: { id } },
  })
  if (data) return data
  if (response.status === 429) {
    // A proxy in front of the server can refuse too, with the header only.
    const body = isApiErrorBody(error) ? (error.details as RateLimit | null) : null
    const seconds = Number(response.headers.get('retry-after')) || body?.retry_after_seconds
    throw new ApiRequestError(429, {
      code: 'rate_limited',
      message_key: 'errors.rate_limited',
      details: { retry_after_seconds: seconds },
    })
  }
  throwApiError(response.status, error)
}
