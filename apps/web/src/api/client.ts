import createClient from 'openapi-fetch'
import { ApiRequestError, isApiErrorBody } from './errors'
import type { components, paths } from './schema.d'

export type ServerAbout = components['schemas']['About']

export const apiClient = createClient<paths>({ baseUrl: '' })

export async function fetchServerAbout(signal?: AbortSignal): Promise<ServerAbout> {
  const { data, error, response } = await apiClient.GET('/api/v1', signal ? { signal } : undefined)
  if (data) {
    return data
  }
  if (isApiErrorBody(error)) {
    throw new ApiRequestError(response.status, error)
  }
  throw new ApiRequestError(response.status, {
    code: 'unknown',
    message_key: 'errors.unknown',
    details: error ?? null,
  })
}
