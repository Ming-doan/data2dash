import { createSignal, For, Show } from 'solid-js'
import IconSearch from '~icons/lucide/search'
import { Input } from '../../components'
import { useI18n } from '../../i18n/context'
import type { Connector } from './api'
import { ConnectorIcon } from './ConnectorIcon'
import { connectorText } from './connectorText'

/** The sources that the runner can read now, with a search. */
export function ConnectorGrid(props: { connectors: readonly Connector[]; href: string }) {
  const { t } = useI18n()
  const [search, setSearch] = createSignal('')
  const name = (connector: Connector) =>
    connectorText(t, connector.display_name_key) ?? connector.kind
  const about = (connector: Connector) => connectorText(t, connector.description_key) ?? ''
  const shown = () => {
    const wanted = search().trim().toLowerCase()
    return props.connectors.filter((connector) =>
      `${connector.kind} ${name(connector)} ${about(connector)}`.toLowerCase().includes(wanted),
    )
  }

  return (
    <div class="flex min-w-0 flex-col gap-3">
      <Input
        type="search"
        label={t('sources.picker.search')}
        leadingIcon={<IconSearch class="size-4" />}
        value={search()}
        onChange={setSearch}
        class="max-w-md"
      />
      <Show
        when={shown().length > 0}
        fallback={
          <p role="status" class="m-0 text-sm text-text-muted">
            {t('sources.picker.noMatch')}
          </p>
        }
      >
        <ul class="d2d-grid m-0 list-none border border-border p-0 sm:grid-cols-2 lg:grid-cols-3">
          <For each={shown()}>
            {(connector) => (
              <li class="flex">
                <a
                  href={`${props.href}?kind=${encodeURIComponent(connector.kind)}`}
                  rel={connector.oauth?.picker ? 'external' : undefined}
                  class="flex min-w-0 flex-1 items-start gap-3 p-3 -outline-offset-2 hover:bg-surface-hover"
                  data-testid={`connector-${connector.kind}`}
                >
                  <ConnectorIcon category={connector.category} />
                  <span class="min-w-0">
                    <span class="block text-sm font-semibold text-text">{name(connector)}</span>
                    <span class="block text-xs text-text-muted">{about(connector)}</span>
                  </span>
                </a>
              </li>
            )}
          </For>
          {/* An odd number of sources must not leave a cell in the color of the lines. */}
          <li class="hidden sm:block" aria-hidden="true" />
          <li class="hidden lg:block" aria-hidden="true" />
        </ul>
      </Show>
    </div>
  )
}
