import { For, Show } from 'solid-js'
import { useI18n } from '../../i18n/context'
import type { SourceWarning } from './api'
import { connectorText } from './connectorText'
import { Notice } from './Notice'

interface Group {
  key: string
  /** The tables or objects that the warning is about. */
  names: string[]
}

function group(warnings: readonly SourceWarning[]): Group[] {
  const groups = new Map<string, Set<string>>()
  for (const warning of warnings) {
    const names = groups.get(warning.message_key) ?? new Set<string>()
    const details = warning.details as { table?: unknown; object?: unknown } | null | undefined
    const name = details?.table ?? details?.object
    if (typeof name === 'string') names.add(name)
    groups.set(warning.message_key, names)
  }
  return [...groups].map(([key, names]) => ({ key, names: [...names] }))
}

/** What the runner warns about, each with what it means and what to do. */
export function Warnings(props: { warnings: readonly SourceWarning[] }) {
  const { t } = useI18n()
  return (
    <For each={group(props.warnings)}>
      {(item) => (
        <Notice
          tone="warn"
          title={connectorText(t, item.key) ?? t('sources.warning.unknown')}
          data-testid="source-warning"
        >
          <p class="m-0">{connectorText(t, `${item.key}_action`)}</p>
          <Show when={item.names.length > 0}>
            <p class="m-0 font-mono text-xs">{item.names.join(', ')}</p>
          </Show>
        </Notice>
      )}
    </For>
  )
}
