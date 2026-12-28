import createClient from 'openapi-fetch'
import { ApiRequestError, isApiErrorBody } from './errors'
import type { paths } from './schema.d'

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

export function throwApiError(status: number, error: unknown): never {
  if (isApiErrorBody(error)) {
    throw new ApiRequestError(status, error)
  }
  throw new ApiRequestError(status, {
    code: 'unknown',
    message_key: 'errors.unknown',
    details: error ?? null,
  })
}
