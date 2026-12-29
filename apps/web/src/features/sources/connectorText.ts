import type { AppTranslator } from '../../i18n/types'

/**
 * The text of a key that a connector names. A test on the runner and the check of the texts make
 * sure that both languages have every such key.
 */
export function connectorText(
  t: AppTranslator,
  key: string | null | undefined,
): string | undefined {
  if (!key) return undefined
  const lookup = t as unknown as (key: string) => string | undefined
  const text = lookup(key)
  // A key without a text comes back as it is.
  return text === key ? undefined : text
}
