import createClient from 'openapi-fetch'
import { ApiRequestError, isApiErrorBody } from './errors'
import type { paths } from './schema.d'

export const apiClient = createClient<paths>({ baseUrl: '' })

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
