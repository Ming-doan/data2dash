import { For, Show } from 'solid-js'
import { useI18n } from '../../i18n/context'

export type SourcesTab = 'relationship' | 'sources' | 'query' | 'new'

const TABS: { tab: SourcesTab; path: string; testId: string }[] = [
  { tab: 'relationship', path: '/relationship', testId: 'tab-relationship' },
  { tab: 'sources', path: '', testId: 'tab-sources' },
  { tab: 'query', path: '/query', testId: 'tab-query' },
  { tab: 'new', path: '/new', testId: 'add-source' },
]

/** The tabs of the Sources area. Each one is a page of its own. */
export function SourcesTabs(props: { projectId: string; current: SourcesTab; canAdd: boolean }) {
  const { t } = useI18n()
  const labels: Record<SourcesTab, () => string> = {
    relationship: () => t('explore.tabs.relationship'),
    sources: () => t('explore.tabs.sources'),
    query: () => t('explore.tabs.query'),
    new: () => t('explore.tabs.new'),
  }

  return (
    <nav aria-label={t('explore.tabs.label')} class="overflow-x-auto border-b border-border px-2">
      <ul class="m-0 flex list-none gap-1 p-0">
        <For each={TABS}>
          {(item) => (
            <Show when={item.tab !== 'new' || props.canAdd}>
              <li>
                <a
                  href={`/projects/${props.projectId}/sources${item.path}`}
                  aria-current={props.current === item.tab ? 'page' : undefined}
                  data-testid={item.testId}
                  class={[
                    'inline-flex h-10 items-center border-b-2 px-3 text-sm whitespace-nowrap no-underline -outline-offset-2',
                    props.current === item.tab
                      ? 'border-accent font-semibold text-text'
                      : 'border-transparent text-text-muted hover:text-text',
                  ]}
                >
                  {labels[item.tab]()}
                </a>
              </li>
            </Show>
          )}
        </For>
      </ul>
    </nav>
  )
}
