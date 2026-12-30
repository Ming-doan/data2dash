import { useSearchParams } from '@solidjs/router'
import { createMemo, Show, untrack } from 'solid-js'
import { SourceList } from '../SourceList'
import { CatalogTree, type Selection } from './CatalogTree'
import { createCatalog } from './createCatalog'
import { TableViewer } from './TableViewer'

/** The tree of the sources, next to the state of the sources or the rows of a table. */
export function ExploreSources(props: { projectId: string; canManage: boolean }) {
  const [query, setQuery] = useSearchParams<{ source?: string; table?: string }>()
  const projectId = untrack(() => props.projectId)
  const catalog = createCatalog(projectId)
  const hasSources = () => Boolean(catalog.sources()?.length)
  const open = createMemo(() =>
    query.source && query.table ? `${query.source}/${query.table}` : undefined,
  )
  const select = (selection: Selection) => {
    setQuery({ source: selection.sourceId, table: selection.tableId })
  }

  return (
    <div
      class={[
        'grid min-w-0 grid-cols-[minmax(0,1fr)]',
        hasSources() ? 'md:grid-cols-[18rem_minmax(0,1fr)]' : undefined,
      ]}
    >
      <Show when={hasSources()}>
        {/* On a narrow screen the rows take the place of the tree. */}
        <div class={['min-w-0 p-4 md:pr-0', open() ? 'hidden md:block' : undefined]}>
          <CatalogTree
            projectId={projectId}
            sources={catalog.sources() ?? []}
            catalog={catalog}
            selection={{ sourceId: query.source, tableId: query.table }}
            onSelect={select}
          />
        </div>
      </Show>
      <div class="min-w-0">
        <Show
          when={open()}
          keyed
          fallback={<SourceList projectId={projectId} canManage={props.canManage} />}
        >
          {(key: string) => {
            const [sourceId = '', tableId = ''] = key.split('/')
            return (
              <TableViewer
                projectId={projectId}
                sourceId={sourceId}
                tableId={tableId}
                onBack={() => select({ sourceId })}
              />
            )
          }}
        </Show>
      </div>
    </div>
  )
}
