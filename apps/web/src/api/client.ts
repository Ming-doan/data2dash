import createClient from 'openapi-fetch'
import { ApiRequestError, isApiErrorBody } from './errors'
import type { components, paths } from './schema.d'

export type ServerAbout = components['schemas']['About']

function defaultBaseUrl(): string {
  if (typeof window === 'undefined') return ''
  const origin = window.location?.origin
  return origin && origin !== 'null' ? origin : ''
}

export const apiClient = createClient<paths>({
  baseUrl: defaultBaseUrl(),
  // Read globalThis.fetch dynamically so unit tests can mock fetch after module load.
  fetch: (request) => globalThis.fetch(request),
})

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
